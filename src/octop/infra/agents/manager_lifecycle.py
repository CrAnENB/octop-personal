"""Agent CRUD, lifecycle and bootstrap mixin (split from manager.py)."""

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


class LifecycleMixin:
    async def shutdown(self) -> None:
        # The idle sweep reads the control-plane DB on a worker thread. Wait for
        # that read to finish before the caller closes the shared connection.
        sweep = self._reclaim_sweep_task
        self._reclaim_sweep_task = None
        if sweep is not None and not sweep.done():
            try:
                await sweep
            except Exception:
                logger.warning("idle reclaim sweep failed during shutdown", exc_info=True)
        self._reclaim_pending.clear()
        # The idle sweep runs list_all on a worker thread. Cancelling that
        # task does not stop the thread, so wait until the scan returns before
        # the caller closes the control-plane connection.
        sweep_task = self._reclaim_sweep_task
        self._reclaim_sweep_task = None
        if sweep_task is not None and not sweep_task.done():
            await sweep_task
        reclaim_task = self._reclaim_task
        self._reclaim_task = None
        if reclaim_task is not None and not reclaim_task.done():
            reclaim_task.cancel()
            with suppress(asyncio.CancelledError):
                await reclaim_task
        await self.memory_slim.close()
        async with self._lock:
            if self._harness_manager:
                try:
                    # Drain SQLite workers before the owning event loop can close.
                    await self._harness_manager.aclose()
                except Exception:
                    logger.exception("harness_manager.aclose() failed")
                self._harness_manager = None
            self._host_models.close()
    async def create(
        self,
        spec: AgentCreateSpec,
        *,
        defer_bootstrap: bool = False,
        workspace_initializer: Callable[[AgentRow, Any], Awaitable[None]] | None = None,
    ) -> AgentRow:
        """Create a new agent, persist to DB, and register with harness."""
        async with self._lock:
            self._assert_agent_name_available(spec.user_id, spec.name)
            if spec.agent_id:
                validate_custom_agent_id(spec.agent_id)
                if self._repos.agent_repo.get(spec.agent_id) is not None:
                    raise OctopError(
                        ErrorCode.AGENT_ID_TAKEN,
                        f"agent_id {spec.agent_id!r} already exists",
                    )
                agent_id = spec.agent_id
            else:
                for _ in range(16):
                    agent_id = new_short_id()
                    if self._repos.agent_repo.get(agent_id) is None:
                        break
                else:
                    raise RuntimeError("failed to allocate unique agent_id")
            _reject_shared_memory_namespace(
                self._repos.agent_repo.list_all(include_disabled=True),
                agent_id,
            )
            runtime_config = dict(spec.runtime_config)
            compaction_set = COMPACTION_CONFIG_KEY in runtime_config
            compaction_value = runtime_config.pop(COMPACTION_CONFIG_KEY, None)
            config = merge_agent_runtime_values(spec.config, runtime_config)
            if compaction_set:
                config = apply_compaction_update(config, compaction_value)
            if spec.persona_mbti:
                config["persona"] = spec.persona_mbti.upper()
            from octop.infra.agents.workspace.dir import (  # noqa: PLC0415
                DEFAULT_SYSTEM_FILES_PATH,
                assert_backend_not_control_plane,
                assert_safe_workspace_dir,
                seed_workspace_dir_on_create,
            )
            from octop.infra.users.resource_policy import (
                POLICY_WORKSPACE_ROOT_DIR,
                apply_default_backend_type,
                apply_workspace_root_to_config,
                assert_agent_quota_available,
                effective_workspace_root_dir,
                raise_if_backend_outside_user_root,
                raise_if_backend_types_disallowed,
                raise_if_workspace_dir_outside_user_root,
            )

            kind = spec.kind if spec.kind in {"expert", "team", "managed"} else "expert"
            if kind == "managed":
                from octop.infra.agents.managed import (  # noqa: PLC0415
                    apply_managed_backend,
                    managed_default_workspace,
                    pin_managed_runtime,
                    require_managed_fields,
                )

                apply_managed_backend(config)
                pin_managed_runtime(config)
                raw_workspace = config.get("workspace_dir")
                if spec.user_id is None and (
                    not isinstance(raw_workspace, str) or not raw_workspace.strip()
                ):
                    config["workspace_dir"] = managed_default_workspace(agent_id)
                runner_raw = config.get("managed_runner")
                if not isinstance(runner_raw, str) or not runner_raw.strip():
                    require_managed_fields(config)
            elif spec.user_id is not None:
                apply_default_backend_type(self._repos.user_policy_repo, spec.user_id, config)
            if spec.user_id is not None:
                if kind != "team":
                    assert_agent_quota_available(
                        self._repos.user_policy_repo,
                        self._repos.agent_repo,
                        spec.user_id,
                    )
                apply_workspace_root_to_config(
                    self._repos.user_policy_repo,
                    spec.user_id,
                    config,
                    fill_missing=True,
                )
                raise_if_backend_outside_user_root(
                    self._repos.user_policy_repo,
                    spec.user_id,
                    config.get("backend"),
                )
                allowed_workspace_root = effective_workspace_root_dir(
                    self._repos.user_policy_repo.get(spec.user_id, POLICY_WORKSPACE_ROOT_DIR)
                )
                if allowed_workspace_root is None:
                    # Without an admin-configured workspace_root_dir policy, ignore
                    # any request-supplied workspace_dir and use the server-assigned
                    # directory for this agent.
                    config.pop("workspace_dir", None)
                else:
                    raise_if_workspace_dir_outside_user_root(
                        self._repos.user_policy_repo,
                        spec.user_id,
                        config,
                    )
                self._assert_named_storage_backends(spec.user_id, config.get("backend"))
                raise_if_backend_types_disallowed(
                    self._repos.user_policy_repo,
                    spec.user_id,
                    config.get("backend"),
                    named_kind=self._named_storage_kind,
                    require_present=True,
                )
                self._assert_model_ref(spec.user_id, spec.default_model)

            assert_backend_not_control_plane(
                config.get("backend"),
                paths=self._paths,
                agent_id=agent_id,
                storage_backend_repo=getattr(self._repos, "storage_backend_repo", None),
            )
            raw_explicit_ws = config.get("workspace_dir")
            if isinstance(raw_explicit_ws, str) and raw_explicit_ws.strip():
                assert_safe_workspace_dir(
                    raw_explicit_ws,
                    config,
                    paths=self._paths,
                    agent_id=agent_id,
                )

            # Create-time: user-assigned workspace_dir wins when allowed by policy;
            # otherwise allocate the server-assigned default directory.
            # After insert, resolve_workspace_dir reads the DB value as source of truth.
            seed_workspace_dir_on_create(config, paths=self._paths, agent_id=agent_id)
            if kind == "managed":
                from octop.infra.agents.managed import require_managed_fields  # noqa: PLC0415

                require_managed_fields(config)
            # ``system_files_path`` is an internal layout control and must not
            # be user-configurable. New agents always use the default prefix.
            config.pop("system_files_path", None)
            config["system_files_path"] = DEFAULT_SYSTEM_FILES_PATH
            if kind == "managed":
                from octop.infra.agents.managed import managed_project_root  # noqa: PLC0415

                runner = config.get("managed_runner")
                if isinstance(runner, str) and runner.strip():
                    config["system_files_path"] = managed_project_root(runner)
            profile = extract_profile_from_config(config)
            config = strip_profile_config(config)
            package_ids_json = (
                dump_id_list(spec.skill_package_ids)
                if spec.skill_package_ids is not None
                else profile.get("skill_package_ids")
            )
            knowledge_ids_json = (
                dump_id_list(spec.knowledge_base_ids)
                if spec.knowledge_base_ids is not None
                else profile.get("knowledge_base_ids")
            )
            if spec.kind == "team":
                mcp_servers_json: str | None = dump_id_list([])
            elif spec.mcp_servers is not None:
                mcp_servers_json = dump_id_list(spec.mcp_servers)
            else:
                raw_mcp = profile.get("mcp_servers")
                mcp_servers_json = raw_mcp if isinstance(raw_mcp, str) else None
            if spec.user_id is not None:
                self._assert_skill_packages_visible(
                    spec.user_id,
                    _stored_id_list(package_ids_json),
                )
                self.validate_knowledge_base_ids(
                    spec.user_id,
                    _stored_id_list(knowledge_ids_json),
                )
            self._repos.agent_repo.create(
                agent_id=agent_id,
                user_id=spec.user_id,
                name=spec.name,
                description=spec.description,
                persona_mbti=spec.persona_mbti,
                default_model=spec.default_model,
                system_prompt=spec.system_prompt,
                config_json=json.dumps(config) if config else None,
                icon=spec.icon,
                template_name=spec.template_name or profile.get("template_name"),
                color=spec.color or profile.get("color"),
                icon_name=spec.icon_name or profile.get("icon_name"),
                icon_url=spec.icon_url or profile.get("icon_url"),
                skill_package_ids=package_ids_json,
                published_expert_id=spec.published_expert_id or profile.get("published_expert_id"),
                welcome_message=(
                    spec.welcome_message
                    if spec.welcome_message is not None
                    else profile.get("welcome_message")
                ),
                knowledge_base_ids=knowledge_ids_json,
                mcp_servers=mcp_servers_json,
                kind=kind,
            )
            row = self._repos.agent_repo.get(agent_id)
            assert row is not None
            if spec.is_shared:
                self._repos.agent_repo.set_shared(agent_id, True)
                row = self._repos.agent_repo.get(agent_id)
                assert row is not None
            if spec.kind == "team":
                from octop.infra.agents.teams.service import seed_team_template

                try:
                    workspace = self._backend_workspace_for_row(row)
                    await seed_team_template(
                        workspace,
                        member_ids=list(spec.member_ids or []),
                    )
                except Exception:
                    await self._abort_incomplete_create(agent_id)
                    raise
            elif spec.template_name:
                await self._seed_expert_template(row, spec.template_name)
            if workspace_initializer is not None:
                try:
                    workspace = self._backend_workspace_for_row(row)
                    await workspace_initializer(row, workspace)
                    row = self._repos.agent_repo.get(agent_id)
                    assert row is not None
                except Exception:
                    await self._abort_incomplete_create(agent_id)
                    raise
            if defer_bootstrap:
                self._repos.agent_repo.set_state(agent_id, "starting")
                row = self._repos.agent_repo.get(agent_id)
                assert row is not None
                asyncio.create_task(
                    self._complete_create_bootstrap(row),
                    name=f"bootstrap-agent-{agent_id}",
                )
            else:
                try:
                    agent = await self._start_agent(row, init_workspace=True)
                except Exception:
                    if spec.kind == "team":
                        await self._abort_incomplete_create(agent_id)
                    raise
                if agent is not None and spec.kind == "team":
                    team_backend = self._backend_spec_for_row(row)
                    if self._spec_is_opensandbox(
                        team_backend
                    ) or self._spec_is_ephemeral_e2b_compat(team_backend):
                        from octop.infra.agents.teams.service import seed_team_template

                        workspace = self._backend_workspace_for_row(row)
                        await seed_team_template(
                            workspace,
                            member_ids=list(spec.member_ids or []),
                        )
                elif agent is not None and spec.template_name:
                    expert_backend = self._backend_spec_for_row(row)
                    if self._spec_is_opensandbox(
                        expert_backend
                    ) or self._spec_is_ephemeral_e2b_compat(expert_backend):
                        await self._seed_expert_template(row, spec.template_name)
                    reload = getattr(agent, "reload_subagents", None)
                    if callable(reload):
                        await asyncio.to_thread(reload)
            self._repos.audit_repo.write(
                actor=ACTOR_SYSTEM, action="agent.create", target=agent_id, payload=spec.name
            )
            if self._proactive_scheduler is not None:
                self._proactive_scheduler.ensure_scheduled(agent_id)
            return row
    async def _abort_incomplete_create(self, agent_id: str) -> None:
        """Best-effort rollback after a failed create. Caller holds ``_lock``."""
        try:
            if self._harness_manager is not None:
                await self._harness_manager.aremove_agent(agent_id)
        except Exception:
            logger.exception("abort team create: harness remove failed for %s", agent_id)
        try:
            row = self._repos.agent_repo.get(agent_id)
            workspace_dir = self.resolve_workspace_dir(agent_id, persist_if_missing=False)
            if row is not None:
                from octop.infra.agents.memory.thread_cleanup import (  # noqa: PLC0415
                    agent_config_from_row,
                    delete_agent_memory_and_checkpoints,
                )

                cfg = agent_config_from_row(row)
                await asyncio.to_thread(
                    delete_agent_memory_and_checkpoints,
                    agent_id=agent_id,
                    thread_ids=self._repos.thread_repo.list_ids_for_agent(agent_id),
                    cfg=cfg,
                    octop_config=self._config,
                    workspace_dir=workspace_dir,
                    paths=self._paths,
                    namespace=self._runtime_memory_namespace(agent_id),
                )
                from octop.infra.agents.workspace.dir import remove_agent_host_dirs  # noqa: PLC0415

                await asyncio.to_thread(
                    remove_agent_host_dirs, cfg, paths=self._paths, agent_id=agent_id
                )
            elif await asyncio.to_thread(workspace_dir.exists):
                managed = {
                    self._paths.agent_workspace(agent_id).resolve(),
                    (self._paths.root / "workspaces" / agent_id).resolve(),
                }
                if workspace_dir.resolve() in managed:
                    await asyncio.to_thread(shutil.rmtree, workspace_dir)
        except OSError:
            logger.exception("abort team create: rmtree failed for %s", agent_id)
        except Exception:
            logger.exception("abort team create: memory purge failed for %s", agent_id)
        try:
            self._repos.agent_repo.delete(agent_id)
        except Exception:
            logger.exception("abort team create: db delete failed for %s", agent_id)
    def _preserve_internal_layout(
        self,
        agent_id: str,
        cfg: dict[str, Any],
        *,
        pin_workspace_dir: bool = False,
    ) -> dict[str, Any]:
        """Keep the internal layout keys that user-facing config updates must not rewrite.

        ``system_files_path`` stays exactly as stored: a legacy agent without it keeps the root
        layout, so a value a client invents is dropped.

        ``pin_workspace_dir`` additionally pins ``workspace_dir`` to the stored value. User-facing
        updates need it — rewriting the directory relocates the agent's workspace, so a scoped or
        container agent would resolve to the classic layout and lose sight of its skills, sessions
        and generated files. The directory is chosen at create and stays fixed. Internal persists
        do not pin: the resolver and the create path must still be able to write it.
        """
        out = dict(cfg)
        row = self._repos.agent_repo.get(agent_id)
        current_raw = parse_config_json(row.config_json) if row and row.config_json else {}
        if "system_files_path" in current_raw:
            out["system_files_path"] = current_raw["system_files_path"]
        else:
            out.pop("system_files_path", None)
        if pin_workspace_dir:
            if "workspace_dir" in current_raw:
                out["workspace_dir"] = current_raw["workspace_dir"]
            else:
                out.pop("workspace_dir", None)
        return out
    async def update(self, agent_id: str, **kwargs: Any) -> AgentRow:
        """Update agent config in DB and reload harness agent in the background."""
        runtime_updates = {
            key: kwargs.pop(key) for key in AGENT_RUNTIME_CONFIG_KEYS if key in kwargs
        }
        compaction_set = COMPACTION_CONFIG_KEY in kwargs
        compaction_value = kwargs.pop(COMPACTION_CONFIG_KEY, None)
        if runtime_updates or compaction_set:
            raw_config = kwargs.get("config_json")
            if raw_config is None:
                current_row = self._repos.agent_repo.get(agent_id)
                if current_row is None:
                    raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
                raw_config = current_row.config_json
            try:
                parsed_config = json.loads(raw_config or "{}")
            except (json.JSONDecodeError, TypeError):
                parsed_config = {}
            if not isinstance(parsed_config, dict):
                parsed_config = {}
            if runtime_updates:
                parsed_config = merge_agent_runtime_values(parsed_config, runtime_updates)
            if compaction_set:
                parsed_config = apply_compaction_update(parsed_config, compaction_value)
            kwargs["config_json"] = json.dumps(parsed_config)
        if "config_json" in kwargs:
            parsed_profile_cfg = parse_config_json(
                kwargs["config_json"] if isinstance(kwargs["config_json"], str) else None
            )
            parsed_profile_cfg = self._preserve_internal_layout(
                agent_id, parsed_profile_cfg, pin_workspace_dir=True
            )
            owner_row = self._repos.agent_repo.get(agent_id)
            if owner_row is not None and getattr(owner_row, "kind", None) == "managed":
                from octop.infra.agents.managed import preserve_managed_config  # noqa: PLC0415

                preserve_managed_config(
                    parsed_profile_cfg,
                    parse_config_json(owner_row.config_json),
                )
            if (
                not compaction_set
                and COMPACTION_CONFIG_KEY not in parsed_profile_cfg
                and owner_row is not None
            ):
                previous = parse_config_json(owner_row.config_json).get(COMPACTION_CONFIG_KEY)
                if isinstance(previous, dict):
                    parsed_profile_cfg[COMPACTION_CONFIG_KEY] = previous
            from octop.infra.agents.workspace.dir import (  # noqa: PLC0415
                assert_backend_not_control_plane,
            )

            assert_backend_not_control_plane(
                parsed_profile_cfg.get("backend"),
                paths=self._paths,
                agent_id=agent_id,
                storage_backend_repo=getattr(self._repos, "storage_backend_repo", None),
            )
            if owner_row is not None and owner_row.user_id is not None:
                from octop.infra.users.resource_policy import (
                    POLICY_WORKSPACE_ROOT_DIR,
                    apply_workspace_root_to_config,
                    effective_workspace_root_dir,
                    persisted_workspace_within_root,
                    raise_if_backend_outside_user_root,
                    raise_if_backend_types_disallowed,
                )

                allowed_root = effective_workspace_root_dir(
                    self._repos.user_policy_repo.get(owner_row.user_id, POLICY_WORKSPACE_ROOT_DIR)
                )
                workspace_in_jail = persisted_workspace_within_root(
                    parsed_profile_cfg, allowed_root
                )
                if workspace_in_jail:
                    apply_workspace_root_to_config(
                        self._repos.user_policy_repo,
                        owner_row.user_id,
                        parsed_profile_cfg,
                        fill_missing=False,
                    )
                raise_if_backend_outside_user_root(
                    self._repos.user_policy_repo,
                    owner_row.user_id,
                    parsed_profile_cfg.get("backend"),
                    reject_host_root=bool(allowed_root) and not workspace_in_jail,
                )
                self._assert_named_storage_backends(
                    owner_row.user_id,
                    parsed_profile_cfg.get("backend"),
                )
                raise_if_backend_types_disallowed(
                    self._repos.user_policy_repo,
                    owner_row.user_id,
                    parsed_profile_cfg.get("backend"),
                    named_kind=self._named_storage_kind,
                    previous=parse_config_json(owner_row.config_json).get("backend"),
                )
            lifted = extract_profile_from_config(parsed_profile_cfg)
            kwargs["config_json"] = dumps_config(parsed_profile_cfg)
            for key, value in lifted.items():
                kwargs.setdefault(key, value)
        if "default_model" in kwargs:
            model_owner = self._repos.agent_repo.get(agent_id)
            if model_owner is not None and model_owner.user_id is not None:
                self._assert_model_ref(model_owner.user_id, kwargs.get("default_model"))
        new_name = kwargs.get("name")
        if isinstance(new_name, str):
            row = self._repos.agent_repo.get(agent_id)
            if row is None:
                raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
            if new_name != row.name:
                self._assert_agent_name_available(
                    row.user_id,
                    new_name,
                    exclude_agent_id=agent_id,
                )
        self._repos.agent_repo.update_config(agent_id, **kwargs)
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
        self._schedule_reload(agent_id)
        return row
    async def set_shared(self, agent_id: str, shared: bool) -> AgentRow:
        """Persist whether other users may access this agent."""
        existing = self._repos.agent_repo.get(agent_id)
        if existing is None:
            raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
        self._repos.agent_repo.set_shared(agent_id, shared)
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
        return row
    def set_icon_url(self, agent_id: str, icon_url: str | None) -> AgentRow:
        """Persist display avatar URL without reloading the harness agent."""
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
        self._repos.agent_repo.update_config(agent_id, icon_url=icon_url)
        updated = self._repos.agent_repo.get(agent_id)
        if updated is None:
            raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
        return updated
    async def delete(self, agent_id: str) -> None:
        """Remove agent from DB, harness runtime, workspace, memory, and checkpoints.

        Checkpoint rows and Postgres memory namespaces are not foreign keys
        of ``agents``. They are deleted before the agent row. If that purge
        fails, the row stays so the delete can be retried.
        """
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
        self._teams.assert_can_delete_agent(agent_id)
        from octop.infra.agents.memory.thread_cleanup import (  # noqa: PLC0415
            agent_config_from_row,
            delete_agent_memory_and_checkpoints,
        )
        from octop.infra.agents.teams import is_team_agent

        cfg = agent_config_from_row(row)
        affected_teams: list[str] = []
        thread_ids = self._repos.thread_repo.list_ids_for_agent(agent_id)
        workspace_dir = self.resolve_workspace_dir(agent_id, persist_if_missing=False)
        async with self._lock:
            if not is_team_agent(row):
                try:
                    affected_teams = self._teams.drop_member(agent_id)
                except Exception:
                    logger.exception("failed to drop deleted expert %s from team rosters", agent_id)
            await asyncio.to_thread(self._quiesce_octop_memory, agent_id)
            await self._harness_manager.aremove_agent(agent_id)  # type: ignore[union-attr]
            try:
                # ``named`` refs must be expanded before the sandbox is detected.
                backend_spec = self._backend_spec_for_row(row, cfg=cfg)
            except (OctopError, ValueError):
                logger.warning("cannot resolve backend of %s; skip CubeSandbox cleanup", agent_id)
                backend_spec = None
            cube = self._agent_cube_spec(backend_spec)
            if cube is not None:
                await asyncio.to_thread(
                    self._destroy_agent_cube_sandbox, self._prepare_cube_backend(cube, row)
                )
            e2b_compat = self._agent_persistent_e2b_compat_spec(backend_spec)
            if e2b_compat is not None:
                await asyncio.to_thread(
                    self._destroy_agent_e2b_compat_sandbox,
                    self._prepare_e2b_compat_backend(e2b_compat, row),
                )
        self._bootstrap_known.pop(agent_id, None)
        self._plugin_tool_labels.pop(agent_id, None)
        await asyncio.to_thread(
            delete_agent_memory_and_checkpoints,
            agent_id=agent_id,
            thread_ids=thread_ids,
            cfg=cfg,
            octop_config=self._config,
            workspace_dir=workspace_dir,
            paths=self._paths,
            namespace=self._runtime_memory_namespace(agent_id),
        )
        try:
            from octop.infra.agents.workspace.dir import remove_agent_host_dirs  # noqa: PLC0415

            await asyncio.to_thread(
                remove_agent_host_dirs, cfg, paths=self._paths, agent_id=agent_id
            )
        except OSError:
            logger.exception("rmtree failed for %s; agent removed from DB anyway", workspace_dir)
        self._repos.agent_repo.delete(agent_id)
        from octop.infra.users.groups import RESOURCE_EXPERT, GroupAccess  # noqa: PLC0415

        GroupAccess(self._repos).clear(RESOURCE_EXPERT, agent_id)
        if self._proactive_scheduler is not None:
            self._proactive_scheduler.cancel(agent_id)
        self._repos.audit_repo.write(actor=ACTOR_SYSTEM, action="agent.delete", target=agent_id)
        for team_id in affected_teams:
            try:
                await self.reload(team_id)
            except Exception:
                logger.exception("failed to reload team %s after dropping %s", team_id, agent_id)
    async def start(self, agent_id: str) -> None:
        """Load agent into harness runtime (no-op config merge)."""
        async with self._lock:
            row = self._repos.agent_repo.get(agent_id)
            if row is None:
                raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
            await self._start_agent(row, init_workspace=False)
    def _lifecycle_lock_for(self, agent_id: str) -> asyncio.Lock:
        lock = self._agent_lifecycle_locks.get(agent_id)
        if lock is None:
            lock = asyncio.Lock()
            self._agent_lifecycle_locks[agent_id] = lock
        return lock
    def _thread_execution_lock(self, agent_id: str, thread_id: str) -> asyncio.Lock:
        key = (agent_id, thread_id)
        lock = self._thread_execution_locks.get(key)
        if lock is None:
            lock = asyncio.Lock()
            self._thread_execution_locks[key] = lock
        return lock
    @staticmethod
    def _is_already_registered_error(exc: BaseException) -> bool:
        return "already exists in the registry" in str(exc)
    def _octop_harness_or_none(self, agent_id: str) -> HarnessAgent | None:
        if self._harness_manager is None:
            return None
        try:
            return self._harness_manager.get_agent(agent_id).agent
        except KeyError:
            return None
    async def stop(self, agent_id: str) -> None:
        """Unload agent from harness runtime and persist ``last_state=stopped``."""
        async with self._lock:
            row = self._repos.agent_repo.get(agent_id)
            if row is None:
                raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
            async with self._lifecycle_lock_for(agent_id):
                await asyncio.to_thread(self._quiesce_octop_memory, agent_id)
                await self._harness_manager.aremove_agent(agent_id)  # type: ignore[union-attr]
                self._bootstrap_known.pop(agent_id, None)
                self._repos.agent_repo.set_state(agent_id, "stopped", error=None)
    def get_row(self, agent_id: str) -> AgentRow | None:
        """Look up an agent row by its public agent_id (ULID). Returns None if absent."""
        return self._repos.agent_repo.get(agent_id)
    def workspace_for_agent(self, agent_id: str) -> Any | None:
        """Return the agent's :class:`BackendWorkspace`.

        Reuses the live harness agent's workspace when the agent is running;
        only falls back to building a fresh backend from the row's spec when
        no live handle exists (agent stopped, failed, or harness not booted).
        """
        row = self.get_row(agent_id)
        if row is None:
            return None
        if self._harness_manager is not None:
            try:
                return self._harness_manager.get_agent(agent_id).agent.workspace
            except KeyError:
                pass
        return self._backend_workspace_for_row(row)
    def list_agents(self, user_id: int) -> list[AgentRow]:
        return self._repos.agent_repo.list_by_user(user_id, include_disabled=False)
    def list_rows(self) -> list[AgentRow]:
        """Return all enabled agent rows (all users), sorted by creation time."""
        return self._repos.agent_repo.list_all(include_disabled=False)
    def resolve_user_agent(self, user_id: int, query: str) -> AgentRow | None:
        """Match an agent owned by *user_id* by id suffix, full id, or name."""
        q = query.strip()
        if not q:
            return None
        rows = self.list_agents(user_id)
        ql = q.lower()
        for row in rows:
            if row.agent_id == q or row.agent_id.endswith(q):
                return row
        for row in rows:
            if row.name.lower() == ql:
                return row
        partial = [r for r in rows if ql in r.name.lower()]
        return partial[0] if len(partial) == 1 else None
    def get_config(self, agent_id: str) -> dict[str, Any]:
        """Return harness config for agent_id, overlaying column skill_package_ids."""
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            return {}
        return self._agent_config_dict(row)
    def persist_harness_config(self, agent_id: str, cfg: dict[str, Any], **extra: Any) -> None:
        """Write harness keys to ``config_json`` and lift leftover profile fields.

        ``dumps_config`` strips profile keys (including ``skill_package_ids``). If those
        still only live in the dict, copy them onto empty columns so a later overlay
        does not drop mounts.
        """
        cfg = self._preserve_internal_layout(agent_id, cfg)
        lifted = extract_profile_from_config(cfg)
        row = self._repos.agent_repo.get(agent_id)
        kwargs: dict[str, Any] = {"config_json": dumps_config(cfg)}
        if row is not None:
            for key, value in lifted.items():
                current = getattr(row, key, None)
                if current is None or (isinstance(current, str) and not str(current).strip()):
                    kwargs[key] = value
        kwargs.update(extra)
        self._repos.agent_repo.update_config(agent_id, **kwargs)
    def resolve_workspace_dir(self, agent_id: str, *, persist_if_missing: bool = True) -> Path:
        """On-disk workspace for Octop host FS ops (delete, memory path, …).

        May map agent-facing ``/.octop/workspaces/…`` onto scoped ``root_dir``.
        ``_build_harness_config`` parses the persisted string directly from
        config — do not route harness through this host join.
        """
        from octop.infra.agents.workspace.dir import (  # noqa: PLC0415
            neutralize_unwritable_local_root,
            resolve_workspace_host_path,
            workspace_dir_from_config,
        )

        cfg = self.get_config(agent_id)
        raw = cfg.get("workspace_dir")
        if isinstance(raw, str) and raw.strip():
            out = workspace_dir_from_config(cfg, paths=self._paths, agent_id=agent_id)
            try:
                intended = resolve_workspace_host_path(raw, cfg)
            except ValueError:
                intended = out
            if persist_if_missing and out.resolve() != intended.resolve():
                logger.warning(
                    "Agent %s: workspace %s is not writable; remapping to %s",
                    agent_id,
                    intended,
                    out,
                )
                new_cfg = neutralize_unwritable_local_root(dict(cfg))
                new_cfg["workspace_dir"] = str(out.resolve())
                if self._repos.agent_repo.get(agent_id) is not None:
                    self.persist_harness_config(agent_id, new_cfg)
            return out

        # Legacy / incomplete row: classic Octop layout only (not scoped create default).
        out = self._paths.ensure_agent_workspace(agent_id)
        if persist_if_missing and self._repos.agent_repo.get(agent_id) is not None:
            new_cfg = dict(cfg)
            new_cfg["workspace_dir"] = str(out.resolve())
            self.persist_harness_config(agent_id, new_cfg)
        return out
    def is_bootstrapped(self, agent_id: str) -> bool:
        """Whether onboarding has completed for a running agent."""
        from octop.infra.agents.teams import is_team_agent  # noqa: PLC0415

        # Team hosts skip BOOTSTRAP.md; they are ready as soon as the row exists.
        if is_team_agent(self.get_row(agent_id)):
            return True
        try:
            agent = self.get_agent(agent_id)
        except OctopError:
            return False
        if self._bootstrap_known.get(agent_id) is True:
            return True
        try:
            known = agent.is_bootstrapped()
        except OctopError:
            return False
        except Exception:
            logger.warning(
                "bootstrap check failed for agent %s; assuming bootstrapped",
                agent_id,
                exc_info=True,
            )
            return True
        if known:
            self._bootstrap_known[agent_id] = True
        return known
    def find_agents_using_provider(self, provider_name: str) -> list[dict[str, str]]:
        """Return agents referencing *provider_name* in config or default_model."""
        return self._providers.find_agents_using_provider(
            agent_repo=self._repos.agent_repo,
            get_config=self.get_config,
            provider_name=provider_name,
        )
    def find_agents_using_storage_backend(self, backend_name: str) -> list[dict[str, str]]:
        """Return agents whose ``config.backend`` references a storage backend by name."""
        from octop.infra.backend.resolver import find_agents_using_storage_backend  # noqa: PLC0415

        return find_agents_using_storage_backend(
            agent_repo=self._repos.agent_repo,
            get_config=self.get_config,
            backend_name=backend_name,
        )
    def get_agent(self, agent_id: str) -> HarnessAgent:
        """Return the live HarnessAgent for agent_id (ULID).

        Raises:
            AGENT_NOT_FOUND — no such agent row
            AGENT_FAILED — agent exists but last start failed
            AGENT_NOT_RUNNING — agent exists but is not loaded in harness
        """
        if self._harness_manager is None:
            raise self._unavailable_error(agent_id)
        try:
            return self._harness_manager.get_agent(agent_id).agent
        except KeyError:
            raise self._unavailable_error(agent_id) from None
    def _unavailable_error(self, agent_id: str) -> OctopError:
        """Map a missing live harness handle to the right public error code."""
        row = self.get_row(agent_id)
        if row is None:
            return OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
        state = (row.last_state or "").strip().lower()
        if state in ("failed", "error"):
            return OctopError(ErrorCode.AGENT_FAILED, f"agent {agent_id!r} failed to start")
        return OctopError(ErrorCode.AGENT_NOT_RUNNING, f"agent {agent_id!r} not running")
    def assert_agents_deletable(self, agent_ids: Sequence[str]) -> None:
        """Raise when any owned agent has an in-flight team job."""
        for agent_id in agent_ids:
            self._teams.assert_can_delete_agent(agent_id)
    async def _complete_create_bootstrap(self, row: AgentRow) -> None:
        """Start harness runtime after create (expert files are already seeded on disk)."""
        try:
            fresh = self._repos.agent_repo.get(row.agent_id)
            if fresh is None:
                return
            agent = await self._start_agent(fresh, init_workspace=True)
            if agent is not None and fresh.template_name:
                reload = getattr(agent, "reload_subagents", None)
                if callable(reload):
                    await asyncio.to_thread(reload)
        except Exception:
            logger.exception("Deferred bootstrap failed for agent %s", row.agent_id)
    async def _start_agent(
        self, row: AgentRow, *, init_workspace: bool = True
    ) -> HarnessAgent | None:
        assert self._harness_manager is not None, "_start_agent called before boot()"
        if self._harness_manager.shared_factory is None:
            self._repos.agent_repo.set_state(row.agent_id, "failed", error=NO_MODELS_CONFIGURED)
            return None
        async with self._lifecycle_lock_for(row.agent_id):
            existing = self._octop_harness_or_none(row.agent_id)
            if existing is not None:
                # Idempotent: a concurrent reload/boot may have already registered.
                self._repos.agent_repo.set_state(row.agent_id, "running", error=None)
                logger.info(
                    "Agent %s (%s) already in harness registry — skip create",
                    row.agent_id,
                    row.name,
                )
                return existing
            self._bootstrap_known.pop(row.agent_id, None)
            try:
                from octop.infra.agents.teams import is_team_agent  # noqa: PLC0415

                cfg, metadata, tags, user_display = self._agent_runtime_bundle(row)
                # Team hosts already have AGENTS/SOUL/MEMORY from seed_team_template.
                # Managed agents only keep AGENTS.md; the ACP runner owns skills
                # and subagents under its own project directory.
                seed_workspace = (
                    init_workspace
                    and not is_team_agent(row)
                    and getattr(row, "kind", None) != "managed"
                )
                entry = await self._harness_manager.acreate_agent(
                    cfg,
                    agent_id=row.agent_id,
                    metadata=metadata,
                    tags=tags,
                    init_workspace=seed_workspace,
                )
                await self._post_start_agent(row, entry.agent, cfg, user_display=user_display)
                self._repos.agent_repo.set_state(row.agent_id, "running", error=None)
                logger.info("Agent %s (%s) started", row.agent_id, row.name)
                return entry.agent
            except Exception as exc:
                recovered = self._octop_harness_or_none(row.agent_id)
                if recovered is not None and self._is_already_registered_error(exc):
                    self._repos.agent_repo.set_state(row.agent_id, "running", error=None)
                    logger.warning(
                        "Agent %s create raced with another loader; using existing registry entry",
                        row.agent_id,
                    )
                    return recovered
                logger.exception("Failed to start agent %s", row.agent_id)
                self._repos.agent_repo.set_state(
                    row.agent_id,
                    "failed",
                    error=format_agent_start_error(exc),
                )
                return None
    async def _notify_agent_started(self, agent_id: str) -> None:
        callback = self._on_agent_started
        if callback is None:
            return
        try:
            await callback(agent_id)
        except Exception:
            logger.exception("agent started callback failed agent=%s", agent_id)
    def _mark_bootstrap_graph_refresh_pending(self, agent_id: str, agent: HarnessAgent) -> None:
        """Record DB-backed config updates; graph rebuild runs on the next turn."""
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            return
        agent._config.system_prompt = row.system_prompt
        if agent._config.memory == ():
            agent._config.memory = None
        self._bootstrap_graph_refresh_pending.add(agent_id)
        logger.info(
            "Bootstrap complete for agent %s — graph refresh deferred to next turn",
            agent_id,
        )
    def _apply_pending_bootstrap_graph_refresh(self, agent_id: str) -> None:
        """Recompile harness graph after bootstrap once no stream is in progress."""
        if agent_id not in self._bootstrap_graph_refresh_pending:
            return
        if self._harness_manager is None:
            return
        try:
            entry = self._harness_manager.get_agent(agent_id)
        except KeyError:
            return
        self._bootstrap_graph_refresh_pending.discard(agent_id)
        try:
            entry.agent._init_graph()
            logger.info("Bootstrap graph refresh applied for agent %s", agent_id)
        except Exception:
            logger.exception("Bootstrap graph refresh failed for agent %s", agent_id)
            self._bootstrap_graph_refresh_pending.add(agent_id)
