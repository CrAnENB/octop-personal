"""Sandbox backend spec resolution and preparation mixin."""

from __future__ import annotations


import asyncio
import json
import logging
import os
import re
import shutil
import threading
import time
from collections.abc import AsyncIterator, Awaitable, Callable, Collection, Sequence
from contextlib import asynccontextmanager, nullcontext, suppress
from dataclasses import dataclass, field, fields, replace
from pathlib import Path
from typing import TYPE_CHECKING, Any, cast

from octop_harness import HarnessAgent, HarnessAgentConfig, HarnessAgentManager
from octop_harness.registry import AgentEntry
from octop_harness.security.models import SecurityPolicy
from octop_memory import MemoryService

from octop.i18n import tr
from octop.i18n.domains.agents import (
    AGENT_START_TIMEOUT,
    NO_MODELS_CONFIGURED,
    format_agent_start_error,
)
from octop.infra.agents.acp import (
    attach_managed_turn,
    install_acp_file_edits,
    install_acp_permission_queue,
    install_acp_tool_titles,
)
from octop.infra.agents.memory.backend import memory_backend_from_agent_config
from octop.infra.agents.memory.slim import MemorySlimCoordinator
from octop.infra.agents.memory_shared_access import shared_memory_tools
from octop.infra.agents.providers import HostModelFactory, ProviderStore, sync_providers_to_harness
from octop.infra.agents.providers.health import ModelHealthRegistry
from octop.infra.agents.providers.reasoning import reasoning_request_parameters
from octop.infra.agents.security import SecuritySettingsStore, ToolGuardRulesStore
from octop.infra.agents.security.hitl_session import (
    HitlSessionPolicyStore,
    apply_session_bypass,
    hitl_thread_scope,
    thread_id_from_request,
)
from octop.infra.agents.settings.acp import ACPSettingsStore, runtime_acp_config
from octop.infra.agents.settings.cls_observability import (
    ClsAgentApplication,
    ClsObservabilitySettings,
    ClsObservabilitySettingsStore,
    env_cls_enabled,
    env_cls_harness_config,
    env_cls_settings,
    probe_env_cls_connection,
)
from octop.infra.agents.settings.compaction import (
    COMPACTION_CONFIG_KEY,
    apply_compaction_update,
    harness_summarization_kwargs,
)
from octop.infra.agents.settings.decision import DecisionSettings, DecisionSettingsStore
from octop.infra.agents.settings.langfuse import LangfuseSettings, LangfuseSettingsStore
from octop.infra.agents.settings.media_generation import (
    MediaGenerationSettings,
    MediaGenerationSettingsStore,
    MediaProviderUpdate,
)
from octop.infra.agents.settings.memory_defaults import (
    GlobalMemoryDefaults,
    infer_aux_model_mode,
    infer_extract_rules_mode,
    load_global_memory_defaults,
    resolve_effective_memory_defaults,
    save_global_memory_defaults,
)
from octop.infra.agents.settings.profile import (
    dump_id_list,
    dumps_config,
    extract_profile_from_config,
    id_list_from_row,
    overlay_skill_package_ids,
    parse_config_json,
    strip_profile_config,
)
from octop.infra.agents.settings.runtime_limits import (
    AGENT_RUNTIME_CONFIG_KEYS,
    apply_agent_runtime_to_stream_request,
    call_guard_middleware,
    merge_agent_runtime_values,
    resolve_model_retry,
)
from octop.infra.agents.settings.runtime_limits import (
    resolve_context_max_tokens as config_context_max_tokens,
)
from octop.infra.backend.adapter import (
    cube_spec_scope,
    e2b_compat_spec_lifecycle,
    e2b_compat_spec_scope,
)
from octop.infra.backend.docker_spec import (
    enrich_docker_backend_spec,
    inject_docker_global_environment,
    omit_docker_volumes,
)
from octop.infra.backend.resolver import (
    default_agent_backend_spec,
    resolve_agent_backend_spec,
    windows_neutralize_host_root,
)
from octop.infra.connectors.builder import (
    build_mcp_server_configs_for_user,
    gateway_mcp_server_names,
    inject_missing_gateway_tools,
)
from octop.infra.connectors.service import ConnectorService
from octop.infra.db.repos.audit import ACTOR_SYSTEM
from octop.infra.errors import ErrorCode, OctopError
from octop.infra.skills.presentation import apply_skill_presentation, localize_skill_summary
from octop.infra.skills.skill_package_store import SkillPackageStore
from octop.infra.skills.workspace_catalog import (
    list_workspace_skill_summaries,
    repair_workspace_skill_manifests,
)
from octop.infra.utils.locale import DEFAULT_LOCALE, Locale, resolve_user_locale
from octop.infra.utils.stream_close import close_event_stream
from octop.infra.utils.turn_failure import turn_model_scope
from octop.infra.utils.ulid import new_short_id

if TYPE_CHECKING:
    from octop.config import OctopConfig
    from octop.infra.agents.experts.catalog import ExpertCatalog
    from octop.infra.agents.plugins.manager import PluginManager
    from octop.infra.cron.manager import CronManager
    from octop.infra.db.repos.agents import AgentRow
    from octop.infra.db.services import RepoBundle
    from octop.infra.proactive.scheduler import ProactiveCareScheduler
    from octop.infra.utils.paths import PathLayout


from octop.infra.agents.manager_support import *  # noqa: F403
logger = logging.getLogger(__name__)  # noqa: F811


class BackendsMixin:
    def _runtime_memory_namespace(self, agent_id: str) -> str:
        from octop.infra.agents.memory.thread_cleanup import runtime_memory_namespace_for

        return runtime_memory_namespace_for(
            agent_id,
            self._repos.agent_repo.list_all(include_disabled=True),
        )
    def _agent_config_dict(self, row: AgentRow) -> dict[str, Any]:
        cfg = parse_config_json(row.config_json)
        return overlay_skill_package_ids(cfg, row)
    def _backend_spec_for_row(
        self,
        row: AgentRow,
        *,
        cfg: dict[str, Any] | None = None,
        workspace_dir: Path | None = None,
    ) -> Any:
        if cfg is None:
            cfg = self._agent_config_dict(row)
        backend_spec = cfg.get("backend")
        if workspace_dir is None:
            workspace_dir = self.resolve_workspace_dir(row.agent_id)
        if row.user_id is not None:
            from octop.infra.users.resource_policy import (
                POLICY_WORKSPACE_ROOT_DIR,
                clamp_backend_to_workspace_root,
                effective_workspace_root_dir,
                persisted_workspace_within_root,
            )

            allowed = effective_workspace_root_dir(
                self._repos.user_policy_repo.get(row.user_id, POLICY_WORKSPACE_ROOT_DIR)
            )
            # Only rewrite a root the files already live under. Creating an
            # expert persists the snapped backend before the workspace exists;
            # startup must not jail a host workspace that was seeded earlier.
            if allowed and persisted_workspace_within_root(cfg, allowed):
                try:
                    backend_spec = clamp_backend_to_workspace_root(backend_spec, allowed)
                except ValueError as exc:
                    raise OctopError(ErrorCode.WORKSPACE_ROOT_RESTRICTED, str(exc)) from exc
        if backend_spec is None:
            return default_agent_backend_spec(workspace_dir)
        resolved = resolve_agent_backend_spec(
            backend_spec,
            repo=self._repos.storage_backend_repo,
        )
        # Windows: the dashboard defaults local backends to root_dir "/", which
        # resolves to a drive other than the workspace and breaks path checks.
        resolved = windows_neutralize_host_root(resolved, workspace_dir=workspace_dir)
        return omit_docker_volumes(resolved)
    def resolved_backend_spec(self, agent_id: str) -> Any:
        """Backend spec for *agent_id* with Octop docker enrichments applied."""
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            return None
        spec = self._backend_spec_for_row(row)
        return self._prepare_e2b_compat_backend(
            self._prepare_cube_backend(self._prepare_docker_backend(spec, row), row),
            row,
        )
    def _owner_username(self, row: AgentRow) -> str | None:
        if row.user_id is None:
            return None
        owner = self._repos.user_repo.get(row.user_id)
        if owner is None:
            return None
        return owner.username or None
    @staticmethod
    def _spec_is_opensandbox(spec: Any) -> bool:
        return isinstance(spec, dict) and str(spec.get("type") or "").lower() == "opensandbox"
    @staticmethod
    def _spec_is_cubesandbox(spec: Any) -> bool:
        return spec == "cubesandbox" or (
            isinstance(spec, dict) and spec.get("type") == "cubesandbox"
        )
    @staticmethod
    def _spec_is_e2b_compat(spec: Any) -> bool:
        if spec == "e2b_compat":
            return True
        if not isinstance(spec, dict):
            return False
        if str(spec.get("type") or "").lower() == "e2b_compat":
            return True
        if spec.get("type") == "composite":
            routes = spec.get("routes")
            children = routes.values() if isinstance(routes, dict) else ()
            return any(
                BackendsMixin._spec_is_e2b_compat(child)
                for child in (spec.get("default"), *children)
            )
        return False
    @classmethod
    def _spec_is_ephemeral_e2b_compat(cls, spec: Any) -> bool:
        if spec == "e2b_compat":
            return True
        if not isinstance(spec, dict):
            return False
        if str(spec.get("type") or "").lower() == "e2b_compat":
            return e2b_compat_spec_lifecycle(spec) == "ephemeral"
        if spec.get("type") == "composite":
            routes = spec.get("routes")
            children = routes.values() if isinstance(routes, dict) else ()
            return any(
                cls._spec_is_ephemeral_e2b_compat(child)
                for child in (spec.get("default"), *children)
            )
        return False
    @classmethod
    def _spec_is_persistent_e2b_compat(cls, spec: Any) -> bool:
        if not isinstance(spec, dict):
            return False
        if str(spec.get("type") or "").lower() == "e2b_compat":
            return e2b_compat_spec_lifecycle(spec) == "persistent"
        if spec.get("type") == "composite":
            routes = spec.get("routes")
            children = routes.values() if isinstance(routes, dict) else ()
            return any(
                cls._spec_is_persistent_e2b_compat(child)
                for child in (spec.get("default"), *children)
            )
        return False
    def _prepare_e2b_compat_backend(self, backend: Any, row: AgentRow) -> Any:
        """Bind persistent e2b_compat ownership while preserving per-instance connection fields."""
        if isinstance(backend, dict) and backend.get("type") == "composite":
            return {
                **backend,
                "default": self._prepare_e2b_compat_backend(backend.get("default"), row),
                "routes": {
                    prefix: self._prepare_e2b_compat_backend(route, row)
                    for prefix, route in (backend.get("routes") or {}).items()
                },
            }
        if not self._spec_is_e2b_compat(backend):
            return backend
        spec = backend if isinstance(backend, dict) else {"type": "e2b_compat"}
        if e2b_compat_spec_lifecycle(spec) != "persistent":
            return backend
        if row.user_id is None:
            raise ValueError("Persistent e2b_compat sandbox requires an agent with an owner")
        return {
            **spec,
            "type": "e2b_compat",
            "lifecycle": "persistent",
            "octop_scope": e2b_compat_spec_scope(spec),
            "octop_user": str(row.user_id),
            "octop_agent": row.agent_id,
        }
    @classmethod
    def _agent_persistent_e2b_compat_spec(cls, backend: Any) -> dict[str, Any] | None:
        """Find an agent-owned persistent e2b_compat sandbox, including inside composite."""
        if not isinstance(backend, dict):
            return None
        if (
            str(backend.get("type") or "").lower() == "e2b_compat"
            and e2b_compat_spec_lifecycle(backend) == "persistent"
            and e2b_compat_spec_scope(backend) == "agent"
        ):
            return backend
        if backend.get("type") == "composite":
            routes = backend.get("routes")
            children = routes.values() if isinstance(routes, dict) else ()
            for spec in (backend.get("default"), *children):
                found = cls._agent_persistent_e2b_compat_spec(spec)
                if found is not None:
                    return found
        return None
    @classmethod
    def _destroy_agent_e2b_compat_sandbox(cls, backend: Any) -> None:
        spec = cls._agent_persistent_e2b_compat_spec(backend)
        if spec is None:
            return
        from octop.infra.backend.e2b_compat_deps import ensure_e2b_compat_deps
        from octop.infra.backend.e2b_compat_sandbox import (
            E2BCompatSandboxMissingError,
            e2b_compat_backend_from_spec,
        )

        ensure_e2b_compat_deps(allow_install=True)
        try:
            sandbox = e2b_compat_backend_from_spec({**spec, "reuse_only": True})
        except E2BCompatSandboxMissingError:
            return
        try:
            sandbox.destroy()
        finally:
            sandbox.close()
    def _prepare_cube_backend(self, backend: Any, row: AgentRow) -> Any:
        """Bind CubeSandbox ownership to the persisted agent and trusted host settings."""
        if isinstance(backend, dict) and backend.get("type") == "composite":
            return {
                **backend,
                "default": self._prepare_cube_backend(backend.get("default"), row),
                "routes": {
                    prefix: self._prepare_cube_backend(route, row)
                    for prefix, route in (backend.get("routes") or {}).items()
                },
            }
        if not self._spec_is_cubesandbox(backend):
            return backend
        if row.user_id is None:
            raise ValueError("CubeSandbox requires an agent with an owner")
        spec = backend if isinstance(backend, dict) else {}
        allowed = {"template", "timeout", "command_timeout"}
        scope = cube_spec_scope(spec)
        prepared = {
            "type": "cubesandbox",
            **{key: value for key, value in spec.items() if key in allowed},
            "octop_scope": scope,
            "octop_user": str(row.user_id),
            "octop_agent": row.agent_id,
        }
        prepared.update(self._cube_workspace_backup())
        return prepared
    @staticmethod
    def _cube_workspace_backup() -> dict[str, Any]:
        """Host-level object-storage mirror for CubeSandbox workspaces.

        Read from the environment rather than agent config: an agent must not be
        able to point its own workspace backup at an arbitrary bucket. Absent
        config means no mirror, and a sandbox that is rebuilt starts empty.
        """
        raw = os.environ.get("OCTOP_CUBE_WORKSPACE_BACKUP", "").strip()
        if not raw:
            return {}
        try:
            spec = json.loads(raw)
        except json.JSONDecodeError as exc:
            raise ValueError("OCTOP_CUBE_WORKSPACE_BACKUP must be a JSON backend spec") from exc
        if not isinstance(spec, dict) or "type" not in spec:
            raise ValueError("OCTOP_CUBE_WORKSPACE_BACKUP must be a JSON object with a 'type' key")
        options: dict[str, Any] = {"workspace_backup": spec}
        path = os.environ.get("OCTOP_CUBE_WORKSPACE_BACKUP_PATH", "").strip()
        if path:
            options["workspace_backup_path"] = path
        prefix = os.environ.get("OCTOP_CUBE_WORKSPACE_BACKUP_PREFIX", "").strip()
        if prefix:
            options["workspace_backup_prefix"] = prefix
        return options
    @classmethod
    def _agent_cube_spec(cls, backend: Any) -> dict[str, Any] | None:
        """Find an agent-owned sandbox, including inside a composite backend."""
        if backend == "cubesandbox":
            return {"type": "cubesandbox"}
        if not isinstance(backend, dict):
            return None
        if backend.get("type") == "cubesandbox" and cube_spec_scope(backend) == "agent":
            return backend
        if backend.get("type") == "composite":
            routes = backend.get("routes")
            children = routes.values() if isinstance(routes, dict) else ()
            for spec in (backend.get("default"), *children):
                cube = cls._agent_cube_spec(spec)
                if cube is not None:
                    return cube
        return None
    @classmethod
    def _destroy_agent_cube_sandbox(cls, backend: Any) -> None:
        spec = cls._agent_cube_spec(backend)
        if spec is None:
            return
        from octop_harness.backends.cube_sandbox import CubeSandbox, CubeSandboxMissingError

        try:
            sandbox = CubeSandbox(
                **{key: value for key, value in spec.items() if key != "type"}, reuse_only=True
            )
        except CubeSandboxMissingError:
            return
        try:
            sandbox.destroy()
        finally:
            sandbox.close()
    def _prepare_docker_backend(self, backend: Any, row: AgentRow) -> Any:
        """Inject Octop docker defaults (prefix / agent_id / username) without overwrite."""
        if not isinstance(backend, dict) or backend.get("type") != "docker":
            return backend
        from octop.infra.utils.env_file import env_file_path  # noqa: PLC0415

        enriched = enrich_docker_backend_spec(
            backend,
            agent_id=row.agent_id,
            username=self._owner_username(row),
        )
        return inject_docker_global_environment(enriched, env_file_path(self._paths.root))
    def _backend_workspace_for_row(
        self,
        row: AgentRow,
        *,
        cfg: dict[str, Any] | None = None,
        workspace_dir: Path | None = None,
        allow_ephemeral_remote: bool = False,
    ) -> Any:
        """Resolve :class:`BackendWorkspace` for *row* without a running harness agent."""
        from octop_harness.backends.workspace import BackendWorkspace  # noqa: PLC0415

        from octop.infra.agents.workspace.dir import system_files_path_from_config  # noqa: PLC0415
        from octop.infra.backend.e2b_compat_deps import ensure_e2b_compat_deps  # noqa: PLC0415
        from octop.infra.backend.opensandbox_deps import ensure_opensandbox_deps  # noqa: PLC0415
        from octop.infra.backend.resolve_backend import resolve_octop_backend  # noqa: PLC0415

        if cfg is None:
            cfg = self._agent_config_dict(row)
        if workspace_dir is None:
            workspace_dir = self.resolve_workspace_dir(row.agent_id)
        backend = self._prepare_docker_backend(
            self._backend_spec_for_row(row, cfg=cfg, workspace_dir=workspace_dir),
            row,
        )
        backend = self._prepare_cube_backend(backend, row)
        backend = self._prepare_e2b_compat_backend(backend, row)
        if (
            self._spec_is_opensandbox(backend) or self._spec_is_ephemeral_e2b_compat(backend)
        ) and not allow_ephemeral_remote:
            # Stopped-agent / seed fallback: do not create a throwaway remote sandbox.
            backend = {
                "type": "filesystem",
                "root_dir": str(workspace_dir),
                "virtual_mode": True,
            }
        elif self._spec_is_opensandbox(backend):
            ensure_opensandbox_deps(allow_install=True)
        elif self._spec_is_e2b_compat(backend):
            ensure_e2b_compat_deps(allow_install=True)
        from octop.infra.backend.compat import adapt_backend_protocol  # noqa: PLC0415

        return BackendWorkspace(
            adapt_backend_protocol(resolve_octop_backend(backend, workspace_dir=workspace_dir)),
            workspace_dir,
            system_files_path=system_files_path_from_config(cfg),
        )
    async def _seed_expert_template(self, row: AgentRow, template_name: str) -> None:
        """Copy bundled expert files into the agent workspace before harness start."""
        if self._expert_catalog is None:
            logger.warning(
                "Agent %s: template_name=%r set but no expert_catalog configured; skipping",
                row.agent_id,
                template_name,
            )
            return

        expert = self._expert_catalog.get(template_name)
        if expert is None:
            logger.warning(
                "Agent %s: expert %r not found in catalog; skipping template copy",
                row.agent_id,
                template_name,
            )
            return

        from octop.infra.agents.experts.catalog import (  # noqa: PLC0415
            MANIFEST_FILENAME,
            seed_expert_directory,
        )

        expert_dir = self._expert_catalog.expert_dir(template_name)
        if not expert.files and not (expert_dir / MANIFEST_FILENAME).is_file():
            return

        seed_backend = self._backend_spec_for_row(row)
        if self._spec_is_opensandbox(seed_backend) or self._spec_is_ephemeral_e2b_compat(
            seed_backend
        ):
            if self._harness_manager is None:
                logger.info(
                    "Agent %s: skip expert template seed until runtime (ephemeral remote sandbox)",
                    row.agent_id,
                )
                return
            try:
                workspace = self._harness_manager.get_agent(row.agent_id).agent.workspace
            except KeyError:
                logger.info(
                    "Agent %s: skip expert template seed until runtime (ephemeral remote sandbox)",
                    row.agent_id,
                )
                return
        else:
            workspace = self._backend_workspace_for_row(row)
        try:
            count = await seed_expert_directory(
                expert_dir=expert_dir,
                workspace=workspace,
                seed_paths=expert.files,
            )
        except Exception as exc:
            logger.warning(
                "Agent %s: expert template %r seed failed: %s",
                row.agent_id,
                template_name,
                exc,
            )
            return
        logger.info(
            "Agent %s: seeded expert template %r (%d files)",
            row.agent_id,
            template_name,
            count,
        )
