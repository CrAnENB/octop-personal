"""MCP tool cache, connectors and tool display name mixin."""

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


class McpMixin:
    async def reload_connectors(
        self,
        agent_id: str,
        *,
        connector_user_id: int | None = None,
    ) -> None:
        """Refresh connector OAuth tokens and reload harness MCP tool registrations."""
        from octop.infra.agents.teams import is_team_agent

        row = self.get_row(agent_id)
        if row is None or is_team_agent(row):
            return
        uid = self._connector_uid_for(row, connector_user_id=connector_user_id)
        if uid is None:
            logger.warning(
                "agent %s: skip connector reload — agent.user_id is NULL and no connector_user_id",
                agent_id,
            )
            return
        self._connector_user_override[agent_id] = uid
        try:
            svc = self._connector_svc
            for inst in self._repos.connector_repo.list_visible(uid):
                if inst.status != "active":
                    continue
                await svc.ensure_fresh_credentials(inst.instance_id, inst.kind)
            await self._reload_agent(agent_id)
        finally:
            self._connector_user_override.pop(agent_id, None)
    async def reload_connectors_for_user(self, user_id: int) -> None:
        self.invalidate_mcp_tool_cache(user_id)
        reloaded: set[str] = set()
        for row in self._repos.agent_repo.list_by_user(user_id, include_disabled=False):
            await self.reload_connectors(row.agent_id, connector_user_id=user_id)
            reloaded.add(row.agent_id)
        # Shared agents (user_id IS NULL) still need this user's connector MCP configs.
        for row in self._repos.agent_repo.list_all(include_disabled=False):
            if row.user_id is not None or row.agent_id in reloaded:
                continue
            await self.reload_connectors(row.agent_id, connector_user_id=user_id)
    def _mcp_cache_gen_snapshot(self, user_id: int, server_name: str) -> tuple[int, int, int]:
        global_gen = getattr(self, "_mcp_tool_cache_global_gen", 0)
        user_gens: dict[int, int] = getattr(self, "_mcp_tool_cache_user_gen", {})
        entry_gens: dict[tuple[int, str], int] = getattr(self, "_mcp_tool_cache_entry_gen", {})
        return (
            global_gen,
            user_gens.get(user_id, 0),
            entry_gens.get((user_id, server_name), 0),
        )
    def _bump_mcp_entry_gen(self, user_id: int, server_name: str) -> None:
        entry_gens = getattr(self, "_mcp_tool_cache_entry_gen", None)
        if entry_gens is None:
            entry_gens = {}
            self._mcp_tool_cache_entry_gen = entry_gens
        key = (user_id, server_name)
        entry_gens[key] = entry_gens.get(key, 0) + 1
    def invalidate_mcp_tool_cache(self, user_id: int | None = None) -> None:
        """Drop cached custom MCP tools without deleting in-use per-server locks.

        Bumps generation counters so any in-flight ``_get_or_load_mcp_tools``
        load that started before invalidation discards its stale cache write.
        """
        if user_id is None:
            self._mcp_tool_cache_global_gen = getattr(self, "_mcp_tool_cache_global_gen", 0) + 1
            self._mcp_tool_cache.clear()
            builtin_failures: dict[tuple[int, str], tuple[float, int | None, str]] | None = getattr(
                self, "_builtin_mcp_failures", None
            )
            if builtin_failures is not None:
                builtin_failures.clear()
            return
        user_gens = getattr(self, "_mcp_tool_cache_user_gen", None)
        if user_gens is None:
            user_gens = {}
            self._mcp_tool_cache_user_gen = user_gens
        user_gens[user_id] = user_gens.get(user_id, 0) + 1
        for cache_key in [k for k in self._mcp_tool_cache if k[0] == user_id]:
            del self._mcp_tool_cache[cache_key]
        builtin_failures = getattr(self, "_builtin_mcp_failures", None)
        if builtin_failures is not None:
            for fail_key in [k for k in builtin_failures if k[0] == user_id]:
                del builtin_failures[fail_key]
    def _invalidate_mcp_cache_for_agent(self, row: AgentRow | None) -> None:
        """Drop custom MCP tool cache entries reachable by *row* during agent reload."""
        if row is None or not isinstance(row.user_id, int):
            self.invalidate_mcp_tool_cache(None)
            return
        self.invalidate_mcp_tool_cache(row.user_id)

        from octop.infra.connectors.custom_mcp import (  # noqa: PLC0415
            CUSTOM_MCP_KIND,
            parse_shared_mcp_server_name,
        )

        repos = getattr(self, "_repos", None)
        connector_repo = getattr(repos, "connector_repo", None) if repos is not None else None

        # 1) If *row.user_id* owns a custom-mcp instance, invalidate every other
        #    user's cached entries for servers shared from that parent instance
        #    (named ``custom__<parent_instance_id>__<server_name>``).
        get_by_user_kind = getattr(connector_repo, "get_by_user_kind", None)
        if callable(get_by_user_kind):
            parent = get_by_user_kind(row.user_id, CUSTOM_MCP_KIND)
            parent_id = getattr(parent, "instance_id", None) if parent is not None else None
            if isinstance(parent_id, str) and parent_id:
                shared_prefix = f"custom__{parent_id}__"
                for cache_key in [
                    k for k in self._mcp_tool_cache if k[1].startswith(shared_prefix)
                ]:
                    del self._mcp_tool_cache[cache_key]
                    self._bump_mcp_entry_gen(cache_key[0], cache_key[1])
                for lock_key in list(self._mcp_tool_cache_locks):
                    if lock_key[1].startswith(shared_prefix):
                        self._bump_mcp_entry_gen(lock_key[0], lock_key[1])

        # 2) If this agent references shared custom MCP servers owned by another
        #    user (``custom__<parent_id>__<short_name>``), invalidate that owner's
        #    matching ``(owner_id, short_name)`` entry without touching unrelated users.
        raw_servers = self.default_mcp_servers(row.agent_id)
        if not raw_servers:
            return
        get_inst = getattr(connector_repo, "get", None)
        for name in raw_servers:
            parsed = parse_shared_mcp_server_name(str(name).strip())
            if parsed is None:
                continue
            parent_id, short_name = parsed
            owner_uid: int | None = None
            if callable(get_inst):
                inst = get_inst(parent_id)
                raw_uid = getattr(inst, "user_id", None) if inst is not None else None
                if isinstance(raw_uid, int):
                    owner_uid = raw_uid
            if owner_uid is not None:
                self._bump_mcp_entry_gen(owner_uid, short_name)
                for cache_key in [
                    k for k in self._mcp_tool_cache if k[0] == owner_uid and k[1] == short_name
                ]:
                    del self._mcp_tool_cache[cache_key]
    def mcp_server_labels_for_user(self, user_id: int) -> dict[str, str]:
        labels: dict[str, str] = {}
        for inst in self._connector_svc.list_instances_for_api(user_id):
            name = str(inst["mcp_server_name"])
            display_name = str(inst.get("display_name") or name)
            labels[name] = display_name.strip() or name
        return labels
    def resolve_tool_display_name_for_chat(
        self,
        *,
        agent_id: str,
        user_id: int | None,
        tool_name: str,
        locale: str,
        mcp_server_labels: dict[str, str] | None = None,
    ) -> str:
        from octop.i18n.domains.tools import resolve_tool_display_name

        uid = user_id
        if uid is None:
            row = self.get_row(agent_id)
            uid = self._connector_uid_for(row) if row is not None else None
        if mcp_server_labels is None:
            mcp_server_labels = self.mcp_server_labels_for_user(uid) if uid is not None else {}
        return resolve_tool_display_name(
            tool_name,
            locale,
            mcp_server_labels=mcp_server_labels,
            plugin_labels=self._plugin_tool_labels.get(agent_id, {}),
        )
    async def _server_lock(self, user_id: int, server_name: str) -> asyncio.Lock:
        key = (user_id, server_name)
        async with self._mcp_tool_cache_guard:
            lock = self._mcp_tool_cache_locks.get(key)
            if lock is None:
                lock = asyncio.Lock()
                self._mcp_tool_cache_locks[key] = lock
            return lock
    async def _get_or_load_mcp_tools(
        self,
        user_id: int,
        server_name: str,
        spec: dict[str, Any],
    ) -> list[Any]:
        """Load custom MCP tools once per user/server/fingerprint; share across agents."""
        from octop_harness.mcp import aload_mcp_tools

        from octop.infra.connectors.mcp_tool_cache import (
            fingerprint_mcp_spec,
            wrap_tools_for_shared_use,
        )

        fp = fingerprint_mcp_spec(spec)
        cache_key = (user_id, server_name, fp)
        cached = self._mcp_tool_cache.get(cache_key)
        if cached is not None:
            return cached

        async with self._mcp_tool_cache_guard:
            cached = self._mcp_tool_cache.get(cache_key)
            if cached is not None:
                return cached
            load_lock = self._mcp_tool_cache_locks.get((user_id, server_name))
            if load_lock is None:
                load_lock = asyncio.Lock()
                self._mcp_tool_cache_locks[(user_id, server_name)] = load_lock

        async with load_lock:
            async with self._mcp_tool_cache_guard:
                cached = self._mcp_tool_cache.get(cache_key)
                if cached is not None:
                    return cached
                start_gen = self._mcp_cache_gen_snapshot(user_id, server_name)
            from octop.infra.utils.env_file import (  # noqa: PLC0415
                env_file_path,
                load_env_file,
                overlay_stdio_spec_env,
            )

            global_env = load_env_file(env_file_path(self._paths.root))
            load_spec = overlay_stdio_spec_env(spec, global_env)
            raw = await aload_mcp_tools({server_name: load_spec})
            from octop.infra.agents.plugins.plugin_tool_names import (  # noqa: PLC0415
                sanitize_plugin_tool_names,
            )

            sanitize_plugin_tool_names(raw)
            server_lock = await self._server_lock(user_id, server_name)
            wrapped = wrap_tools_for_shared_use(raw, server_lock)
            async with self._mcp_tool_cache_guard:
                if self._mcp_cache_gen_snapshot(user_id, server_name) == start_gen:
                    self._mcp_tool_cache[cache_key] = wrapped
                    stale = [
                        key
                        for key in self._mcp_tool_cache
                        if key[0] == user_id and key[1] == server_name and key[2] != fp
                    ]
                    for key in stale:
                        del self._mcp_tool_cache[key]
                    logger.info(
                        "mcp tool cache store user=%s server=%s fingerprint=%s tools=%d",
                        user_id,
                        server_name,
                        fp,
                        len(wrapped),
                    )
                else:
                    logger.info(
                        "mcp tool cache discarded stale load user=%s server=%s fingerprint=%s",
                        user_id,
                        server_name,
                        fp,
                    )
            return wrapped
    def merge_turn_mcp_servers(
        self,
        user_id: int,
        explicit: list[str] | None,
        *,
        apply_defaults: bool | None = None,
        extra_defaults: list[str] | None = None,
        agent_owner_id: int | None = None,
    ) -> list[str] | None:
        """Resolve turn MCP servers vs default_open plus optional expert defaults."""
        return self._connector_svc.merge_turn_mcp_servers(
            user_id,
            explicit,
            apply_defaults=apply_defaults,
            extra_defaults=extra_defaults,
            agent_owner_id=agent_owner_id,
        )
    def present_mcp_names_for_viewer(
        self,
        owner_user_id: int,
        viewer_user_id: int,
        names: list[str],
    ) -> list[str]:
        """Catalog names a non-owner selects for this expert's stored MCP picks."""
        return self._connector_svc.present_mcp_names_for_viewer(
            owner_user_id=owner_user_id,
            viewer_user_id=viewer_user_id,
            names=names,
        )
    def align_mcp_names_to_harness(
        self,
        owner_user_id: int,
        viewer_user_id: int,
        names: list[str],
    ) -> list[str]:
        """Viewer catalog names → names registered on the expert owner's harness."""
        return self._connector_svc.align_mcp_names_to_harness(
            owner_user_id=owner_user_id,
            viewer_user_id=viewer_user_id,
            names=names,
        )
    def mcp_names_for_chips(
        self,
        owner_user_id: int,
        viewer_user_id: int,
        requested: list[str],
        harness_names: list[str],
    ) -> list[str]:
        """History-chip names for the MCP servers actually attached to the turn."""
        return self._connector_svc.mcp_names_for_chips(
            owner_user_id=owner_user_id,
            viewer_user_id=viewer_user_id,
            requested=requested,
            harness_names=harness_names,
        )
    def default_mcp_servers(self, agent_id: str) -> list[str]:
        """Composer MCP servers selected on the expert for new sessions."""
        from octop.infra.agents.teams import is_team_agent

        row = self._repos.agent_repo.get(agent_id)
        if row is None or is_team_agent(row):
            return []
        return id_list_from_row(row, "mcp_servers")
    def _get_builtin_mcp_failures(
        self,
    ) -> dict[tuple[int, str], tuple[float, int | None, str]]:
        store: dict[tuple[int, str], tuple[float, int | None, str]] | None = getattr(
            self, "_builtin_mcp_failures", None
        )
        if store is None:
            store = {}
            self._builtin_mcp_failures = store
        return store
    async def connector_auth_blocked(
        self, user_id: int, server_names: list[str]
    ) -> list[dict[str, Any]]:
        """Of the MCP servers that failed to load, the ones waiting for authorization."""
        blocked: list[dict[str, Any]] = []
        try:
            blocked = await self._connector_svc.auth_blocked_servers(user_id, server_names)
        except Exception:
            logger.warning("connector auth check failed for user=%s", user_id, exc_info=True)
        seen = {str(item.get("server_name") or item.get("kind") or "") for item in blocked}
        failures = self._get_builtin_mcp_failures()
        for name in server_names:
            if name in seen:
                continue
            entry = failures.get((user_id, name))
            if entry is not None and entry[1] in (401, 403):
                blocked.append(
                    {
                        "server_name": name,
                        "display_name": name,
                        "kind": name,
                        "status": "auth_failed",
                        "http_status": entry[1],
                    }
                )
        return blocked
    async def _attach_gateway_tools(
        self,
        agent: HarnessAgent,
        *,
        agent_id: str,
        user_id: int,
        server_names: list[str],
    ) -> None:
        """Add gateway connector tools to the running agent without rebuilding it.

        A rebuild would drop the harness instance (and with it the checkpointer
        pool an in-flight turn still writes to) only to run the very same
        in-process injection at the end of ``_post_start_agent``.
        """
        repo = self._repos.connector_repo
        if not repo.connector_feature_allows(user_id):
            return
        for inst in repo.list_visible(user_id):
            if inst.status != "active" or inst.mcp_server_name not in server_names:
                continue
            try:
                await self._connector_svc.ensure_fresh_credentials(inst.instance_id, inst.kind)
            except Exception:
                logger.exception(
                    "prepare_chat_mcp agent=%s: credential refresh failed for %s",
                    agent_id,
                    inst.mcp_server_name,
                )
        for name in server_names:
            agent.config.mcp_server_configs.setdefault(name, {})
        extra = self._agently_write_interrupts(user_id)
        if extra:
            current = {**(getattr(agent.config, "interrupt_on", None) or {}), **extra}
            store = getattr(self, "_hitl_session_store", None)
            if store is not None:
                current = apply_session_bypass(current, store) or current
            agent.config.interrupt_on = current
        inject_missing_gateway_tools(
            agent,
            svc=self._connector_svc,
            connector_repo=repo,
            user_id=user_id,
            agent_id=agent_id,
            mcp_server_configs=agent.config.mcp_server_configs,
        )
    def _connector_uid_for(
        self,
        row: AgentRow,
        *,
        connector_user_id: int | None = None,
    ) -> int | None:
        override = self._connector_user_override.get(row.agent_id)
        if override is not None:
            return override
        if connector_user_id is not None:
            return connector_user_id
        return row.user_id
