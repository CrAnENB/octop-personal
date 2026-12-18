"""Settings stores, skill packages, knowledge bases and guards mixin."""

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


class SettingsMixin:
    def active_observability_backend(self) -> str:
        """Return which tracing backend is currently active: cls | langfuse | cls_env | none."""
        if self._cls_observability.load().configured:
            return "cls"
        if self._langfuse.load().configured:
            return "langfuse"
        if env_cls_enabled():
            return "cls_env"
        return "none"
    def effective_cls_settings(self) -> tuple[str, ClsObservabilitySettings]:
        backend = self.active_observability_backend()
        if backend == "cls_env":
            return backend, env_cls_settings()
        return backend, self._cls_observability.load()
    async def test_effective_cls_connection(self, locale: str) -> dict[str, Any]:
        backend, cfg = self.effective_cls_settings()
        if not cfg.can_probe:
            key = "environment_incomplete" if backend == "cls_env" else "saved_incomplete"
            return {
                "ok": False,
                "api_ok": None,
                "otlp_ok": None,
                "error": tr(f"cls_cli.{key}", locale),
            }
        if backend == "cls_env":
            return await probe_env_cls_connection(cfg)
        return await self._cls_observability.test_connection()
    def _resolve_observability_harness_config(self) -> Any | None:
        cls_cfg = self._cls_observability.harness_config()
        if cls_cfg is not None:
            return cls_cfg
        if self._langfuse.load().configured:
            return self._langfuse.harness_config()
        env_cfg = env_cls_harness_config()
        if env_cfg is not None:
            return env_cfg
        return self._langfuse.harness_config()
    def _sync_observability_to_harness(self) -> None:
        if self._harness_manager is not None:
            self._harness_manager.set_langfuse(self._resolve_observability_harness_config())
    def save_langfuse(
        self,
        *,
        enabled: bool,
        public_key: str,
        host: str,
        secret_key: str | None = None,
    ) -> LangfuseSettings:
        """Persist Langfuse settings and push them into the harness runtime."""
        view = self._langfuse.save(
            enabled=enabled,
            public_key=public_key,
            host=host,
            secret_key=secret_key,
        )
        if enabled and self._cls_observability.load().enabled:
            self._repos.settings_repo.set("observability_cls_enabled", "false")
        self._sync_observability_to_harness()
        return view
    async def save_cls(
        self,
        *,
        enabled: bool,
        region: str = "",
        topic_id: str = "",
        application_id: str = "",
        application_name: str = "octop",
        access_type: str = "Langfuse",
        use_internal_endpoint: bool = False,
        endpoint: str | None = None,
        mask_content: bool = False,
        auth_mode: str | None = None,
        api_key: str | None = None,
        secret_id: str | None = None,
        secret_key: str | None = None,
        auto_create_app: bool = False,
        logset_id: str | None = None,
        reuse_existing: bool = True,
    ) -> tuple[ClsObservabilitySettings, ClsAgentApplication | None]:
        """Persist Tencent Cloud CLS observability settings and hot-update the harness runtime.

        Supports both API Key (``auth_mode="api_key"``) and Cloud API keys
        (``auth_mode="aksk"``). When ``enabled=True``, ``auto_create_app=True``, and
        ``topic_id`` is empty under ``aksk`` mode, automatically creates (or reuses) a
        CLS AgentObs application via ``CreateAgentApplication``.
        """
        resolved_topic = topic_id.strip()
        resolved_app_id = application_id.strip()
        resolved_app_name = application_name.strip() or "octop"
        resolved_access_type = access_type.strip() or "Langfuse"
        provisioned_app: ClsAgentApplication | None = None
        effective_auth_mode = self._cls_observability.resolve_auth_mode(
            auth_mode=auth_mode,
            api_key=api_key,
            secret_id=secret_id,
            secret_key=secret_key,
        )

        if enabled and auto_create_app and not resolved_topic:
            if effective_auth_mode == "api_key":
                raise OctopError(
                    ErrorCode.SLASH_BAD_ARGS,
                    "auto_create_app requires SecretId/SecretKey (auth_mode='aksk'); "
                    "in API Key mode please provide topic_id directly",
                )
            provisioned_app = await self._cls_observability.create_application(
                region=region,
                application_name=resolved_app_name,
                access_type=resolved_access_type,
                logset_id=logset_id,
                reuse_existing=reuse_existing,
                secret_id=secret_id,
                secret_key=secret_key,
            )
            resolved_topic = provisioned_app.topic_id
            resolved_app_id = provisioned_app.application_id
            resolved_app_name = provisioned_app.application_name
            resolved_access_type = provisioned_app.access_type

        view = self._cls_observability.save(
            enabled=enabled,
            region=region,
            topic_id=resolved_topic,
            application_id=resolved_app_id,
            application_name=resolved_app_name,
            access_type=resolved_access_type,
            use_internal_endpoint=use_internal_endpoint,
            endpoint=endpoint,
            mask_content=mask_content,
            auth_mode=auth_mode,
            api_key=api_key,
            secret_id=secret_id,
            secret_key=secret_key,
        )
        self._sync_observability_to_harness()
        return view, provisioned_app
    async def save_decision(
        self,
        *,
        enabled: bool,
        provider: str,
        endpoint: str,
        model: str,
        skills: bool,
        tools: bool,
        team: bool,
        threshold: float,
        tool_min_count: int,
        api_key: str | None = None,
        services: list[dict[str, object]] | None = None,
    ) -> DecisionSettings:
        """Persist the decision switch and rebuild agents so the middleware mounts or not."""
        view = self._decision.save(
            enabled=enabled,
            provider=provider,
            endpoint=endpoint,
            model=model,
            skills=skills,
            tools=tools,
            team=team,
            threshold=threshold,
            tool_min_count=tool_min_count,
            api_key=api_key,
            services=services,
        )
        await self.reload_all()
        return view
    async def probe_decision(
        self,
        *,
        endpoint: str | None = None,
        api_key: str | None = None,
        model: str | None = None,
        provider: str | None = None,
    ) -> dict[str, Any]:
        return await self._decision.probe(
            endpoint=endpoint,
            api_key=api_key,
            model=model,
            provider=provider,
        )
    async def save_media_generation(
        self,
        *,
        enabled: bool,
        providers: list[MediaProviderUpdate],
        default_image_provider: str | None,
        default_video_provider: str | None,
        default_three_d_provider: str | None = None,
    ) -> MediaGenerationSettings:
        """Persist media settings and rebuild running harness agents."""
        view = self._media_generation.save(
            enabled=enabled,
            providers=providers,
            default_image_provider=default_image_provider,
            default_video_provider=default_video_provider,
            default_three_d_provider=default_three_d_provider,
        )
        await self.reload_all()
        return view
    def save_security(self, policy: SecurityPolicy | dict[str, Any]) -> SecurityPolicy:
        """Persist security policy and push it into harness agents."""
        resolved = self._security.save(policy)
        if self._harness_manager is not None:
            try:
                self._harness_manager.set_security_policy(self._security.harness_policy())
            except Exception:
                logger.exception("failed to apply security policy to running harness agents")
        return resolved
    async def apply_persona_mbti(self, agent_id: str, code: str) -> AgentRow:
        """Persist MBTI persona on the agent row and reload harness runtime."""
        norm = code.upper()
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")

        from octop.infra.agents.persona import PersonaLoader  # noqa: PLC0415

        loader = PersonaLoader()
        persona_text = loader.render(
            mbti=norm,
            agent_name=row.name,
            user_display="User",
            custom=None,
        )

        cfg = self.get_config(agent_id)
        cfg["persona"] = norm
        self.persist_harness_config(
            agent_id,
            cfg,
            persona_mbti=norm,
            system_prompt=persona_text,
        )
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
        self._schedule_reload(agent_id)
        return row
    async def update_config_json(self, agent_id: str, config_json: str) -> AgentRow:
        """Patch ``config_json`` and reload the harness runtime in the background."""
        parsed = self._preserve_internal_layout(
            agent_id, parse_config_json(config_json), pin_workspace_dir=True
        )
        lifted = extract_profile_from_config(parsed)
        self._repos.agent_repo.update_config(
            agent_id,
            config_json=dumps_config(parsed),
            **lifted,
        )
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
        self._schedule_reload(agent_id)
        return row
    async def persist_skills_disabled(self, agent_id: str, disabled: set[str]) -> None:
        """Persist ``skills_disabled`` and hot-sync the running agent (no rebuild).

        Unlike :meth:`update_config_json`, this does not schedule a harness reload.
        Skill enable/disable and marketplace install only need the filter set updated.
        """
        from octop.infra.agents.builtin_skills import store_skills_disabled  # noqa: PLC0415

        cfg = self.get_config(agent_id)
        store_skills_disabled(cfg, disabled)
        self.persist_harness_config(agent_id, cfg)
        self.sync_skills_disabled(agent_id, skills_disabled_set(cfg))
    async def persist_tools_disabled(self, agent_id: str, disabled: set[str]) -> None:
        """Persist builtin ``tools_disabled`` and hot-sync the effective denylist."""
        from octop.infra.agents.settings.tool_catalog import normalize_tools_disabled

        cfg = self.get_config(agent_id)
        cleaned = normalize_tools_disabled(sorted(disabled))
        cfg["tools_disabled"] = cleaned
        self.persist_harness_config(agent_id, cfg)
        self.sync_effective_tools_disabled(agent_id)
    async def persist_plugin_tools_config(
        self,
        agent_id: str,
        plugins: dict[str, Any],
    ) -> None:
        """Persist ``config.plugins`` and hot-sync tool denylist (no harness reload)."""
        cfg = self.get_config(agent_id)
        cfg["plugins"] = plugins
        self.persist_harness_config(agent_id, cfg)
        self.sync_effective_tools_disabled(agent_id)
    def _skill_package_store(self) -> SkillPackageStore:
        return SkillPackageStore(
            repo=self._repos.skill_package_repo,
            root=self._paths.skill_packages_dir,
            database=self._config.database,
        )
    def _resolve_skill_package_dirs(self, agent_id: str) -> list[str]:
        """Resolve persisted package ids to existing absolute package skill directories."""
        store = self._skill_package_store()
        row = self._repos.agent_repo.get(agent_id)
        owner_id = row.user_id if row is not None else None
        roots: list[str] = []
        for package_id in skill_package_ids_list(self.get_config(agent_id)):
            package = self._repos.skill_package_repo.get(package_id)
            if package is None:
                continue
            if owner_id is not None and not self._skill_package_visible(owner_id, package):
                continue
            roots.append(str(store.package_skills_dir(package_id).resolve()))
        return roots
    @staticmethod
    def _normalize_skills_dir_config(value: Any) -> list[str]:
        if isinstance(value, str | bytes):
            text = str(value).strip()
            return [text] if text else []
        if isinstance(value, Sequence):
            out: list[str] = []
            for item in value:
                text = str(item).strip()
                if text:
                    out.append(text)
            return out
        return []
    @staticmethod
    def _backend_supports_host_skill_packages(
        spec: Any,
        *,
        workspace_dir: Path | None = None,
    ) -> bool:
        """Local backends that can mount global package host paths via skills_dir.

        POSIX defaults use ``root_dir='/'``. Windows defaults scope the backend to
        the agent workspace (``root_dir='/'`` is unsafe across drives) — both are
        local host backends and may attach absolute ``skills_dir`` package roots.
        """
        if not isinstance(spec, dict):
            return False
        kind = str(spec.get("type") or "").lower()
        if kind not in {"local_shell", "filesystem"}:
            return False
        root_dir = str(spec.get("root_dir") or "").strip()
        if not root_dir:
            return False
        from octop.infra.agents.workspace.dir import is_explicit_host_root  # noqa: PLC0415

        # ``/`` on POSIX, or a drive root (``C:/``) on Windows. Both can see the
        # host path of a global skill package.
        if is_explicit_host_root(root_dir):
            return True
        if workspace_dir is None:
            return False
        try:
            return Path(root_dir).resolve() == Path(workspace_dir).resolve()
        except OSError:
            return False
    @staticmethod
    def _backend_blocks_acp_outbound(
        spec: Any,
        *,
        workspace_dir: Path | None = None,
    ) -> bool:
        """True when a scoped directory sandbox is active for this backend.

        Used by the dashboard ACP page (via the mirrored TS helper) to lock
        runner enable/edit while viewing a jailed agent. Host-rooted local
        backends (``/``, ``\\``, or empty) and the agent workspace root are
        not treated as a jail. Non-local backends count as blocked for that
        UI. Inbound ``octop acp`` and the per-agent ``acp_runner`` tool toggle
        are unaffected.
        """
        if not isinstance(spec, dict):
            return True
        kind = str(spec.get("type") or "").lower()
        if kind not in {"local_shell", "filesystem"}:
            return True
        root_dir = str(spec.get("root_dir") or "").strip()
        if root_dir in {"", "/", "\\"}:
            return False
        if workspace_dir is not None:
            try:
                if Path(root_dir).resolve() == Path(workspace_dir).resolve():
                    return False
            except OSError:
                pass
        return True
    async def persist_skill_package_ids(self, agent_id: str, package_ids: list[str]) -> None:
        """Persist package ids after validation and hot-sync a running agent.

        Unlike :meth:`update_config_json`, this does not schedule a harness rebuild.
        Mounting packages only needs ``skills_dir`` updated so list/enable keep working.
        """
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
        normalized_ids = self.validate_skill_package_ids(package_ids)
        if row.user_id is not None:
            self._assert_skill_packages_visible(row.user_id, normalized_ids)
        workspace_dir = self.resolve_workspace_dir(agent_id)
        if normalized_ids and not self._backend_supports_host_skill_packages(
            self._backend_spec_for_row(row),
            workspace_dir=workspace_dir,
        ):
            raise OctopError(
                ErrorCode.SKILL_PACKAGE_BACKEND_UNSUPPORTED,
                "skill packages currently support only local_shell/filesystem backends "
                "with host root '/' or the agent workspace root",
            )
        cfg = self.get_config(agent_id)
        self._repos.agent_repo.update_config(
            agent_id,
            skill_package_ids=dump_id_list(normalized_ids),
            config_json=dumps_config(cfg),
        )
        if getattr(row, "kind", None) == "managed":
            fresh = self._repos.agent_repo.get(agent_id)
            if fresh is not None:
                self._link_managed_skill_packages(fresh)
        self.sync_skill_package_dirs(agent_id)
    def _link_managed_skill_packages(self, row: AgentRow) -> None:
        """Point the runner's skills directory at the selected packages."""
        cfg = self.get_config(row.agent_id)
        runner = cfg.get("managed_runner")
        if not isinstance(runner, str) or not runner.strip():
            return
        from octop.infra.agents.managed import link_managed_skill_packages  # noqa: PLC0415

        link_managed_skill_packages(
            self.resolve_workspace_dir(row.agent_id),
            runner.strip(),
            [Path(item) for item in self._resolve_skill_package_dirs(row.agent_id)],
        )
    def sync_skill_package_dirs(self, agent_id: str) -> None:
        """Hot-update ``skills_dir`` on the running harness agent (no rebuild)."""
        try:
            agent = self.get_agent(agent_id)
        except OctopError:
            return
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            return
        cfg = self.get_config(agent_id)
        backend = self._backend_spec_for_row(row)
        workspace_dir = self.resolve_workspace_dir(agent_id)
        supports_packages = self._backend_supports_host_skill_packages(
            backend,
            workspace_dir=workspace_dir,
        )
        configured = self._normalize_skills_dir_config(cfg.get("skills"))
        package_dirs = self._resolve_skill_package_dirs(agent_id) if supports_packages else []
        if getattr(row, "kind", None) == "managed":
            from octop.infra.agents.managed import managed_skill_dir  # noqa: PLC0415

            runner = cfg.get("managed_runner")
            runner_dir = (
                managed_skill_dir(runner.strip())
                if isinstance(runner, str) and runner.strip()
                else ""
            )
            skill_dirs = [runner_dir, *package_dirs] if runner_dir else list(package_dirs)
        else:
            skill_dirs = configured + package_dirs
        config = getattr(agent, "config", None)
        if config is None:
            config = getattr(agent, "_config", None)
        if config is not None and hasattr(config, "skills_dir"):
            config.skills_dir = skill_dirs or None
        reload = getattr(agent, "reload_subagents", None)
        if callable(reload):
            reload()
        else:
            init_graph = getattr(agent, "_init_graph", None)
            if callable(init_graph):
                init_graph()
    def validate_skill_package_ids(self, package_ids: list[str]) -> list[str]:
        """Normalize package ids and ensure each package still exists."""
        normalized_ids = skill_package_ids_list({"skill_package_ids": package_ids})
        for package_id in normalized_ids:
            if self._repos.skill_package_repo.get(package_id) is None:
                raise OctopError(
                    ErrorCode.SKILL_PACKAGE_NOT_FOUND,
                    f"skill package {package_id!r} not found",
                )
        return normalized_ids
    def _user_is_admin(self, user_id: int | None) -> bool:
        if user_id is None or user_id <= 0:
            return False
        user = self._repos.user_repo.get(user_id)
        return user is not None and user.role == "admin"
    def model_ref_allowed_for_user(self, user_id: int, model_ref: str | None) -> bool:
        from octop.infra.agents.providers.turn_access import canonicalize_model_ref_for_grants
        from octop.infra.users.groups import model_ref_allowed

        if user_id <= 0:
            return False
        canonical = canonicalize_model_ref_for_grants(self._repos, model_ref)
        return model_ref_allowed(
            self._repos,
            user_id=user_id,
            is_admin=self._user_is_admin(user_id),
            model_ref=canonical,
        )
    def _assert_model_ref(self, user_id: int, model_ref: str | None) -> None:
        from octop.infra.agents.providers.turn_access import canonicalize_model_ref_for_grants
        from octop.infra.users.groups import RESOURCE_MODEL, GroupAccess

        ref = (canonicalize_model_ref_for_grants(self._repos, model_ref) or "").strip()
        if not ref or ref.lower() == "auto" or "/" not in ref:
            return
        if user_id <= 0:
            raise OctopError(
                ErrorCode.RESOURCE_NOT_ALLOWED,
                "resource is not visible to this user",
            )
        GroupAccess(self._repos).assert_allowed(
            user_id=user_id,
            is_admin=self._user_is_admin(user_id),
            resource_type=RESOURCE_MODEL,
            resource_key=ref,
            is_owner=False,
        )
    def _named_storage_kind(self, name: str) -> str | None:
        row = self._repos.storage_backend_repo.get_by_name(name)
        if row is None:
            return None
        kind = (row.kind or "").strip().lower()
        return kind or None
    def _assert_named_storage_backends(self, user_id: int, backend: Any) -> None:
        from octop.infra.backend.resolver import collect_named_storage_backend_refs
        from octop.infra.users.groups import RESOURCE_STORAGE_BACKEND, GroupAccess

        refs = collect_named_storage_backend_refs(backend)
        if not refs:
            return
        access = GroupAccess(self._repos)
        is_admin = self._user_is_admin(user_id)
        for name in refs:
            access.assert_allowed(
                user_id=user_id,
                is_admin=is_admin,
                resource_type=RESOURCE_STORAGE_BACKEND,
                resource_key=str(name),
                is_owner=False,
            )
    def _skill_package_shared_with(self, user_id: int, package: Any) -> bool:
        """Private packages stay with the owner. Groups cannot open them."""
        if self._user_is_admin(user_id):
            return True
        if str(user_id) == str(getattr(package, "created_by", "")):
            return True
        return bool(getattr(package, "shared", False))
    def _skill_package_visible(self, user_id: int, package: Any) -> bool:
        from octop.infra.users.groups import RESOURCE_SKILL_PACKAGE, GroupAccess

        if not self._skill_package_shared_with(user_id, package):
            return False
        return GroupAccess(self._repos).allows(
            user_id=user_id,
            is_admin=self._user_is_admin(user_id),
            resource_type=RESOURCE_SKILL_PACKAGE,
            resource_key=str(package.id),
            is_owner=str(user_id) == str(package.created_by),
        )
    def _assert_skill_packages_visible(self, user_id: int, package_ids: list[str]) -> None:
        from octop.infra.users.groups import RESOURCE_SKILL_PACKAGE, GroupAccess

        access = GroupAccess(self._repos)
        is_admin = self._user_is_admin(user_id)
        for package_id in package_ids:
            package = self._repos.skill_package_repo.get(package_id)
            if package is None:
                continue
            if not self._skill_package_shared_with(user_id, package):
                raise OctopError(ErrorCode.SKILL_PACKAGE_NOT_FOUND, "skill package not found")
            access.assert_allowed(
                user_id=user_id,
                is_admin=is_admin,
                resource_type=RESOURCE_SKILL_PACKAGE,
                resource_key=str(package.id),
                is_owner=str(user_id) == str(package.created_by),
            )
    def persist_knowledge_base_ids(self, agent_id: str, knowledge_base_ids: list[str]) -> None:
        """Persist composer knowledge-base defaults without reloading harness."""
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
        normalized = (
            self.validate_knowledge_base_ids(row.user_id, knowledge_base_ids)
            if row.user_id is not None
            else skill_package_ids_list({"skill_package_ids": knowledge_base_ids})
        )
        self._repos.agent_repo.update_config(
            agent_id,
            knowledge_base_ids=dump_id_list(normalized),
        )
    def persist_mcp_servers(self, agent_id: str, mcp_servers: list[str]) -> None:
        """Persist composer connector defaults without reloading harness."""
        from octop.infra.agents.teams import is_team_agent

        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            raise OctopError(ErrorCode.AGENT_NOT_FOUND, f"agent {agent_id!r} not found")
        if is_team_agent(row):
            self._repos.agent_repo.update_config(agent_id, mcp_servers=dump_id_list([]))
            return
        normalized = (
            self.validate_mcp_servers(row.user_id, mcp_servers)
            if row.user_id is not None
            else skill_package_ids_list({"skill_package_ids": mcp_servers})
        )
        self._repos.agent_repo.update_config(
            agent_id,
            mcp_servers=dump_id_list(normalized),
        )
    def validate_knowledge_base_ids(self, user_id: int, knowledge_base_ids: list[str]) -> list[str]:
        """Normalize ids and ensure each knowledge base is visible to *user_id*."""
        normalized = skill_package_ids_list({"skill_package_ids": knowledge_base_ids})
        if not normalized:
            return []
        visible = {base.id for base in self._repos.knowledge_repo.list_visible(user_id)}
        unknown = [kb_id for kb_id in normalized if kb_id not in visible]
        if unknown:
            raise OctopError(
                ErrorCode.KNOWLEDGE_NOT_FOUND,
                f"knowledge base(s) not found: {', '.join(unknown)}",
            )
        return normalized
    def validate_mcp_servers(self, user_id: int, mcp_servers: list[str]) -> list[str]:
        """Normalize MCP server names and ensure they are available to *user_id*."""
        normalized = skill_package_ids_list({"skill_package_ids": mcp_servers})
        if not normalized:
            return []
        try:
            return list(self._connector_svc.validate_mcp_servers_for_user(user_id, normalized))
        except ValueError as exc:
            raise OctopError(ErrorCode.CONNECTOR_NOT_BOUND, str(exc)) from exc
    def assert_backend_supports_skill_packages(
        self,
        backend_spec: Any | None,
        *,
        workspace_dir: Path | None = None,
    ) -> None:
        """Raise when *backend_spec* cannot mount host skill-package paths."""
        resolved_workspace = workspace_dir or self._paths.agent_workspace("_probe")
        if backend_spec is None:
            resolved = default_agent_backend_spec(resolved_workspace)
        else:
            resolved = resolve_agent_backend_spec(
                backend_spec,
                repo=self._repos.storage_backend_repo,
            )
        if self._backend_supports_host_skill_packages(
            resolved,
            workspace_dir=resolved_workspace,
        ):
            return
        raise OctopError(
            ErrorCode.SKILL_PACKAGE_BACKEND_UNSUPPORTED,
            "skill packages currently support only local_shell/filesystem backends "
            "with host root '/' or the agent workspace root",
        )
    async def refresh_agents_for_package(self, package_id: str) -> None:
        """Hot-sync running agents that mount a changed package."""
        for row in self._repos.agent_repo.list_all(include_disabled=False):
            if package_id not in skill_package_ids_list(self.get_config(row.agent_id)):
                continue
            self.sync_skill_package_dirs(row.agent_id)
    async def strip_skill_package_id(self, package_id: str) -> None:
        """Remove a deleted package id from every agent and hot-sync running agents."""
        for row in self._repos.agent_repo.list_all():
            cfg = self.get_config(row.agent_id)
            package_ids = skill_package_ids_list(cfg)
            if package_id not in package_ids:
                continue
            remaining = [item for item in package_ids if item != package_id]
            self._repos.agent_repo.update_config(
                row.agent_id,
                skill_package_ids=dump_id_list(remaining),
                config_json=dumps_config(cfg),
            )
            self.sync_skill_package_dirs(row.agent_id)
    def resolve_context_max_tokens(self, agent_id: str, *, fallback: int = 128_000) -> int:
        """Return the configured context cap for *agent_id* (``max_input_length``)."""
        return config_context_max_tokens(self.get_config(agent_id), fallback=fallback)
    async def list_skill_summaries(
        self,
        agent_id: str,
        *,
        locale: Locale | None = None,
    ) -> list[dict[str, Any]]:
        """Installed skills for *agent_id* (harness catalog + package ``kind`` labels).

        Harness lists builtin / workspace / ``skills_dir`` entries (all non-builtin as
        ``kind="workspace"``). Octop relabels mounted skill-package slugs to
        ``kind="package"`` unless the agent workspace has its own copy.
        """
        from octop.infra.utils.frontmatter import parse_frontmatter

        agent = self.get_agent(agent_id)
        cfg = self.get_config(agent_id)
        workspace_dir = self.resolve_workspace_dir(agent_id)
        repaired = repair_workspace_skill_manifests(workspace_dir)
        if repaired:
            logger.warning(
                "repaired invalid UTF-8 skill manifests for agent %s: %s",
                agent_id,
                ", ".join(repaired),
            )

        try:
            harness_rows = list(await agent.list_skill_summaries())
        except (OSError, PermissionError, UnicodeDecodeError, UnicodeError) as exc:
            logger.warning(
                "harness list_skill_summaries failed for agent %s; using workspace fallback: %s",
                agent_id,
                exc,
            )
            harness_rows = list_workspace_skill_summaries(
                workspace_dir,
                skills_disabled=skills_disabled_set(cfg),
            )
        except ExceptionGroup as exc:
            # Starlette/anyio may wrap a single UnicodeDecodeError in a group.
            if not any(
                isinstance(inner, OSError | PermissionError | UnicodeDecodeError | UnicodeError)
                for inner in exc.exceptions
            ):
                raise
            logger.warning(
                "harness list_skill_summaries failed for agent %s; using workspace fallback: %s",
                agent_id,
                exc,
            )
            harness_rows = list_workspace_skill_summaries(
                workspace_dir,
                skills_disabled=skills_disabled_set(cfg),
            )
        # Surface unrepairable manifests that harness silently skipped.
        present = {
            str(row.get("slug") or "").strip()
            for row in harness_rows
            if str(row.get("slug") or "").strip()
        }
        for row in list_workspace_skill_summaries(
            workspace_dir,
            skills_disabled=skills_disabled_set(cfg),
            include_corrupt=True,
        ):
            if not row.get("corrupt"):
                continue
            slug = str(row.get("slug") or "").strip()
            if not slug or slug in present:
                continue
            harness_rows.append(row)
            logger.warning(
                "agent %s skill %s skipped: %s",
                agent_id,
                slug,
                row.get("error") or "corrupt",
            )
        from octop_harness.skills import catalog as harness_skill_catalog  # noqa: PLC0415

        if getattr(harness_skill_catalog, "SKILL_PRESENTATION_METADATA_VERSION", 0) < 1:
            workspace = getattr(agent, "workspace", None)
            aread = getattr(workspace, "aread_text", None)
            if callable(aread):
                for index, row in enumerate(harness_rows):
                    if row.get("label") or row.get("display_name"):
                        continue
                    slug = str(row.get("slug") or "").strip()
                    if not slug:
                        continue
                    root = "_builtin_skills" if row.get("kind") == "builtin" else "skills"
                    manifest = await aread(f"{root}/{slug}/SKILL.md")
                    if manifest is None:
                        continue
                    meta, _body = parse_frontmatter(manifest)
                    harness_rows[index] = apply_skill_presentation(row, meta)
        package_ids = skill_package_ids_list(cfg)
        if not package_ids:
            if locale is not None:
                return [localize_skill_summary(row, locale) for row in harness_rows]
            return harness_rows

        disabled = skills_disabled_set(cfg)
        store = self._skill_package_store()
        package_by_slug: dict[str, dict[str, Any]] = {}
        for package_id in package_ids:
            if self._repos.skill_package_repo.get(package_id) is None:
                continue
            for summary in store.list_skill_summaries(package_id):
                slug = str(summary.get("slug") or "").strip()
                if not slug:
                    continue
                name = str(summary.get("name") or slug)
                package_by_slug[slug] = {
                    **summary,
                    "kind": "package",
                    "package_id": package_id,
                    "enabled": slug not in disabled and name not in disabled,
                }

        merged: dict[str, dict[str, Any]] = {}
        for row in harness_rows:
            slug = str(row.get("slug") or "").strip()
            if slug:
                merged[slug] = dict(row)

        workspace = getattr(agent, "workspace", None)
        for slug, package_row in package_by_slug.items():
            has_workspace = False
            if workspace is not None:
                aread = getattr(workspace, "aread_text", None)
                if callable(aread):
                    manifest = await aread(f"skills/{slug}/SKILL.md")
                    if manifest is not None:
                        meta, _body = parse_frontmatter(manifest)
                        has_workspace = not bool(meta.get("removed"))
            if has_workspace:
                if slug in merged:
                    merged[slug]["kind"] = "workspace"
                continue
            merged[slug] = package_row

        kind_order = {"builtin": 0, "package": 1, "workspace": 2}
        rows = sorted(
            merged.values(),
            key=lambda row: (
                kind_order.get(str(row.get("kind")), 99),
                str(row.get("slug", "")),
            ),
        )
        if locale is not None:
            return [localize_skill_summary(row, locale) for row in rows]
        return rows
    async def list_subagent_summaries(self, agent_id: str) -> list[dict[str, Any]]:
        """Installed subagents for *agent_id* (delegates to octop-harness catalog)."""
        agent = self.get_agent(agent_id)
        rows = [dict(row) for row in await agent.list_subagent_summaries()]
        await _fill_missing_subagent_colors(agent, rows)
        return rows
    def sync_skills_disabled(self, agent_id: str, disabled: set[str]) -> None:
        """Push ``skills_disabled`` to the running harness agent (hot update).

        No-op when the agent is not loaded — persisted config still applies on
        the next start via ``_build_harness_config``. Mirrors
        :meth:`sync_tools_disabled` so a stopped/failed agent cannot turn a
        successful settings save into an API error.
        """
        try:
            agent = self.get_agent(agent_id)
        except OctopError:
            return
        setter = getattr(agent, "set_skills_disabled", None)
        if callable(setter):
            setter(disabled)
    def sync_tools_disabled(self, agent_id: str, disabled: set[str]) -> None:
        """Push ``tools_disabled`` to the running harness agent (hot update).

        No-op when the agent is not loaded — persisted config still applies on
        the next start via ``_build_harness_config``.
        """
        try:
            agent = self.get_agent(agent_id)
        except OctopError:
            return
        setter = getattr(agent, "set_tools_disabled", None)
        if callable(setter):
            setter(disabled)
    def strip_team_host_runtime_tools(self, agent_id: str) -> None:
        """Drop leftover MCP / connector tools on a running team host."""
        from octop.infra.agents.teams import is_team_agent

        if not is_team_agent(self.get_row(agent_id)):
            return
        try:
            agent = self.get_agent(agent_id)
        except OctopError:
            return
        configs = getattr(agent.config, "mcp_server_configs", None)
        mcp_tools = getattr(agent, "_mcp_tools", None)
        if configs:
            agent.config.mcp_server_configs = {}
        if mcp_tools:
            replace = getattr(agent, "replace_mcp_tools", None)
            if callable(replace):
                replace([])
        self.sync_effective_tools_disabled(agent_id)
    def sync_effective_tools_disabled(self, agent_id: str) -> None:
        """Hot-sync builtin + plugin denylist derived from current agent config."""
        from octop_harness.plugins import PluginRegistry

        from octop.infra.agents.settings.tool_catalog import effective_tools_disabled
        from octop.infra.agents.teams import host_tools_disabled, is_team_agent

        cfg = self.get_config(agent_id)
        global_plugins = (
            self._plugin_manager.global_enabled_map() if self._plugin_manager is not None else {}
        )
        registered = [(reg.plugin_id, reg.name) for reg in PluginRegistry().all_tools()]
        disabled = effective_tools_disabled(
            cfg,
            registered_plugin_tools=registered,
            global_plugins=global_plugins,
        )
        if is_team_agent(self.get_row(agent_id)):
            disabled = set(host_tools_disabled(disabled))
        self.sync_tools_disabled(agent_id, disabled)
    def _assert_agent_name_available(
        self,
        user_id: int | None,
        name: str,
        *,
        exclude_agent_id: str | None = None,
    ) -> None:
        if user_id is None:
            return
        for row in self._repos.agent_repo.list_by_user(user_id):
            if row.name == name and row.agent_id != exclude_agent_id:
                raise OctopError(
                    ErrorCode.AGENT_NAME_TAKEN,
                    f"agent name {name!r} already in use",
                )
    def default_knowledge_base_ids(self, agent_id: str) -> list[str]:
        """Composer knowledge bases selected on the expert for new sessions."""
        row = self._repos.agent_repo.get(agent_id)
        if row is None:
            return []
        return id_list_from_row(row, "knowledge_base_ids")
