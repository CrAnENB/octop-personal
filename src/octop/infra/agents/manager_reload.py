"""Provider, model, fallback and thread-model reload mixin."""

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


class ReloadMixin:
    def _turn_model_access_from_request(self, request: dict[str, Any]) -> Any:
        raw = request.get("user")
        if isinstance(raw, bool) or not isinstance(raw, int | str):
            return nullcontext()
        try:
            user_id = int(raw)
        except ValueError:
            return nullcontext()
        return self._turn_model_access_for_user(user_id)
    def _turn_model_access_for_thread(self, thread_id: str) -> Any:
        repos = getattr(self, "_repos", None)
        thread_repo = getattr(repos, "thread_repo", None) if repos is not None else None
        if thread_repo is None:
            return nullcontext()
        row = thread_repo.get(thread_id)
        user_id = row.user_id if row is not None else 0
        return self._turn_model_access_for_user(user_id)
    def _turn_model_access_for_user(self, user_id: int) -> Any:
        from octop.infra.agents.providers.turn_access import turn_model_access

        return turn_model_access(user_id, is_admin=self._user_is_admin(user_id))
    def _auto_route_candidates(self, *, needs_multimodal: bool) -> list[Any]:
        from octop.infra.agents.providers.turn_access import filter_auto_route_candidates

        return filter_auto_route_candidates(
            self._providers.list_auto_route_candidates(needs_multimodal=needs_multimodal),
            repos=self._repos,
        )
    def get_thread_model(self, agent_id: str, thread_id: str) -> str | None:
        if self._harness_manager is None:
            return None
        model_ref = self._harness_manager.get_thread_model(agent_id, thread_id)
        if not isinstance(model_ref, str) or not model_ref.strip():
            return None
        ref = model_ref.strip()
        providers = getattr(self, "_providers", None)
        is_usable = getattr(providers, "is_model_ref_usable", None)
        if callable(is_usable) and is_usable(ref) is False:
            self.clear_thread_model(agent_id, thread_id)
            return None
        return ref
    def set_thread_model(self, agent_id: str, thread_id: str, model: str) -> None:
        if self._harness_manager is not None:
            self._harness_manager.set_thread_model(agent_id, thread_id, model)
    def clear_thread_model(self, agent_id: str, thread_id: str) -> None:
        if self._harness_manager is not None:
            self._harness_manager.clear_thread_model(agent_id, thread_id)
        repos = getattr(self, "_repos", None)
        thread_repo = getattr(repos, "thread_repo", None) if repos is not None else None
        clear_db = (
            getattr(thread_repo, "clear_model_ref", None) if thread_repo is not None else None
        )
        if callable(clear_db):
            clear_db(thread_id)
    def _resolve_configured_fallback_model_ref(self) -> str | None:
        """Return the configured fallback without applying runtime health."""
        name, model_id = self._repos.settings_repo.get_active_model()
        if name and model_id:
            ref = f"{name}/{model_id}"
            if self._providers.is_model_ref_usable(ref):
                return ref
        return self._providers.resolve_first_model_ref()
    def resolve_fallback_model_ref(self, *, user_id: int | None = None) -> str | None:
        """Return the first healthy model for an automatic route (filtered by user grants)."""
        from octop.infra.agents.providers.turn_access import current_turn_model_access

        effective_uid = user_id
        if effective_uid is None:
            access = current_turn_model_access()
            if access is not None and not access[1]:
                effective_uid = access[0]

        def _allowed(ref: str) -> bool:
            if effective_uid is None:
                return True
            if effective_uid <= 0:
                return False
            return self.model_ref_allowed_for_user(effective_uid, ref)

        configured = self._resolve_configured_fallback_model_ref()
        if configured and self._model_health.is_routable(configured) and _allowed(configured):
            return configured
        for candidate in self._providers.list_auto_route_candidates(needs_multimodal=False):
            if self._model_health.is_routable(candidate.ref) and _allowed(candidate.ref):
                return candidate.ref
        return None
    def is_auto_route_model_available(self, ref: str) -> bool:
        """Return whether a usable model can start an automatic route now."""
        return self._providers.is_model_ref_usable(ref) and self._model_health.is_routable(ref)
    async def reload(self, agent_id: str) -> None:
        """Rebuild harness runtime for one agent (e.g. after plugin install)."""
        await self._reload_agent(agent_id)
    async def reload_all(self) -> None:
        """Rebuild harness runtime for every enabled agent (bounded parallel)."""
        self.invalidate_mcp_tool_cache(None)
        agent_ids = [
            row.agent_id for row in self._repos.agent_repo.list_all(include_disabled=False)
        ]
        await self._reload_agents(agent_ids)
    def reload_octop_harnesss(self) -> None:
        """Rebuild harness agents in place (e.g. after tool-guard rules changed on disk).

        Does not rebuild Octop-side agent config from the DB — use :meth:`reload` for that.
        """
        if self._harness_manager is not None:
            self._harness_manager.rebuild_all_agents()
    def _agent_uses_auto_default(self, row: AgentRow) -> bool:
        cfg = self.get_config(row.agent_id)
        return self._providers.resolve_explicit_default_model(row, cfg) is None
    def _provider_reload_impact_ids(
        self,
        *,
        provider_name: str | None = None,
        active_model_changed: bool = False,
    ) -> list[str]:
        """Agent IDs that must be rebuilt after a provider / active-model change.

        AUTO agents bake a resolved fallback model ref into their harness config
        at build time (active model first, else first usable) and that ref is
        invisible to the DB config scan, so a provider change can strand it
        (#2388). An AUTO agent is rebuilt when the active model changed or,
        for a named provider change, when its baked ref points at that provider
        or no longer matches what a build would resolve now. Explicit refs to
        other providers are left alone.
        """
        rows = self._repos.agent_repo.list_all(include_disabled=False)
        if provider_name is None and not active_model_changed:
            return [row.agent_id for row in rows]

        enabled_ids = {row.agent_id for row in rows}
        auto_ids = {row.agent_id for row in rows if self._agent_uses_auto_default(row)}
        impact: set[str] = set()
        for row in rows:
            if row.last_state in _AGENT_STATES_NEEDING_MODEL_RELOAD or (
                active_model_changed and row.agent_id in auto_ids
            ):
                impact.add(row.agent_id)

        if provider_name:
            for ref in self.find_agents_using_provider(provider_name):
                aid = ref.get("agent_id")
                if isinstance(aid, str) and aid in enabled_ids:
                    impact.add(aid)
            impact.update(
                self._stale_auto_default_ids(
                    provider_name=provider_name,
                    enabled_ids=enabled_ids,
                    auto_ids=auto_ids,
                )
            )
            impact.update(
                self._memory_aux_provider_impact_ids(
                    provider_name=provider_name,
                    rows=rows,
                )
            )

        return sorted(impact)
    def _memory_aux_provider_impact_ids(
        self,
        *,
        provider_name: str,
        rows: list[AgentRow],
    ) -> set[str]:
        """Agents whose effective or live memory aux model references *provider_name*."""
        prefix = f"{provider_name}/"
        global_defaults = self.get_global_memory_defaults()
        impact: set[str] = set()
        memory_enabled_ids: set[str] = set()
        for row in rows:
            cfg = parse_config_json(row.config_json)
            raw_mem = cfg.get("memory")
            mem = raw_mem if isinstance(raw_mem, dict) else {}
            if mem.get("memory_enabled") is False:
                continue
            memory_enabled_ids.add(row.agent_id)
            effective = resolve_effective_memory_defaults(mem, global_defaults)
            if effective.effective_aux_model and effective.effective_aux_model.startswith(prefix):
                impact.add(row.agent_id)
        if self._harness_manager is not None:
            for entry in self._harness_manager.list_agents():
                aid = getattr(entry, "agent_id", None)
                if not isinstance(aid, str) or aid not in memory_enabled_ids:
                    continue
                built_cfg = getattr(entry, "config", None)
                if getattr(built_cfg, "memory_enabled", True) is False:
                    continue
                for field_name in ("memory_aux_light_model", "memory_aux_heavy_model"):
                    ref = getattr(built_cfg, field_name, None)
                    if isinstance(ref, str) and ref.startswith(prefix):
                        impact.add(aid)
        return impact
    def get_global_memory_defaults(self) -> GlobalMemoryDefaults:
        """Return the process-wide default memory extraction settings."""
        return load_global_memory_defaults(self._repos.settings_repo)
    async def save_global_memory_defaults(
        self,
        defaults: GlobalMemoryDefaults,
    ) -> tuple[GlobalMemoryDefaults, list[str]]:
        """Persist global memory defaults and reload all inheriting enabled agents."""
        before = self.get_global_memory_defaults()
        saved = save_global_memory_defaults(self._repos.settings_repo, defaults)
        affected = await self.on_global_memory_defaults_changed(
            aux_model_changed=before.aux_model != saved.aux_model,
            rules_changed=(
                before.extract_keep_rules != saved.extract_keep_rules
                or before.extract_skip_rules != saved.extract_skip_rules
            ),
        )
        return saved, affected
    async def on_global_memory_defaults_changed(
        self,
        *,
        aux_model_changed: bool,
        rules_changed: bool,
    ) -> list[str]:
        """Return affected enabled agents, refreshing active runtimes when available."""
        if not aux_model_changed and not rules_changed:
            return []
        rows = self._repos.agent_repo.list_all(include_disabled=False)
        impact: list[str] = []
        for row in rows:
            cfg = parse_config_json(row.config_json)
            raw_mem = cfg.get("memory")
            mem = raw_mem if isinstance(raw_mem, dict) else {}
            if mem.get("memory_enabled") is False:
                continue
            inherits_model = aux_model_changed and infer_aux_model_mode(mem) == "inherit"
            inherits_rules = rules_changed and infer_extract_rules_mode(mem) == "inherit"
            if inherits_model or inherits_rules:
                impact.append(row.agent_id)
        if self._harness_manager is not None and impact:
            stopped = {row.agent_id for row in rows if row.last_state == "stopped"}
            await self._reload_agents([aid for aid in impact if aid not in stopped])
        return impact
    def _stale_auto_default_ids(
        self,
        *,
        provider_name: str,
        enabled_ids: set[str],
        auto_ids: set[str],
    ) -> set[str]:
        """AUTO agents whose baked fallback ref went stale after a provider change.

        The DB config only shows AUTO, so read the built harness configs:
        rebuild when the baked ref points at the changed provider or differs
        from what a build would resolve now. An agent built while no model was
        usable has no baked ref at all, so it is rebuilt as soon as a fallback
        exists — otherwise it would keep running without a model until restart.
        """
        if self._harness_manager is None or not auto_ids:
            return set()
        new_fallback = self._resolve_configured_fallback_model_ref()
        prefix = f"{provider_name}/"
        stale: set[str] = set()
        for entry in self._harness_manager.list_agents():
            aid = getattr(entry, "agent_id", None)
            if not isinstance(aid, str) or aid not in auto_ids:
                continue
            built = getattr(getattr(entry, "config", None), "default_model", None)
            if not isinstance(built, str) or not built:
                if new_fallback is not None:
                    stale.add(aid)
                continue
            if built.startswith(prefix) or (new_fallback is not None and built != new_fallback):
                stale.add(aid)
        return stale & enabled_ids
    async def _reload_agents(self, agent_ids: list[str]) -> None:
        """Reload agents concurrently with a fixed concurrency cap."""
        if not agent_ids:
            return
        sem = asyncio.Semaphore(_PROVIDER_RELOAD_CONCURRENCY)

        async def _one(agent_id: str) -> None:
            async with sem:
                try:
                    await self._reload_agent(agent_id)
                except Exception:
                    logger.exception("Parallel reload failed for agent %s", agent_id)

        await asyncio.gather(*(_one(agent_id) for agent_id in agent_ids))
    def _prune_stale_thread_models(
        self,
        *,
        provider_name: str | None = None,
        user_ids: Collection[int] | None = None,
    ) -> None:
        """Evict unusable or disallowed thread model overrides from memory and DB."""
        prefix = f"{provider_name}/" if provider_name else None
        user_filter = {int(uid) for uid in user_ids} if user_ids is not None else None
        repos = getattr(self, "_repos", None)
        thread_repo = getattr(repos, "thread_repo", None) if repos is not None else None

        def _is_thread_model_valid(uid: int, ref: str) -> bool:
            is_usable = getattr(self._providers, "is_model_ref_usable", None)
            if callable(is_usable) and is_usable(ref) is False:
                return False
            return not (
                repos is not None
                and getattr(repos, "user_repo", None) is not None
                and (uid <= 0 or not self.model_ref_allowed_for_user(uid, ref))
            )

        clear_stale = getattr(thread_repo, "clear_stale_model_refs", None) if thread_repo else None
        if callable(clear_stale):
            clear_stale(
                is_valid=_is_thread_model_valid,
                provider_name=provider_name,
                user_ids=user_filter,
            )

        if self._harness_manager is None:
            return
        get_thread = getattr(thread_repo, "get", None) if thread_repo is not None else None
        for entry in self._harness_manager.list_agents():
            agent = getattr(entry, "agent", None)
            thread_models = getattr(agent, "_thread_models", None)
            if not isinstance(thread_models, dict) or not thread_models:
                continue
            for tid, ref in list(thread_models.items()):
                if not isinstance(ref, str) or not ref.strip():
                    continue
                if prefix is not None and not ref.lower().startswith(prefix.lower()):
                    continue
                thread_uid: int | None = None
                if callable(get_thread):
                    thread_row = get_thread(tid)
                    if thread_row is not None:
                        thread_uid = int(thread_row.user_id or 0)
                if user_filter is not None and (
                    thread_uid is None or thread_uid not in user_filter
                ):
                    continue
                stale = self._providers.is_model_ref_usable(ref) is False
                if (
                    not stale
                    and thread_uid is not None
                    and repos is not None
                    and getattr(repos, "user_repo", None) is not None
                ):
                    stale = thread_uid <= 0 or not self.model_ref_allowed_for_user(thread_uid, ref)
                if stale:
                    clear = getattr(agent, "clear_thread_model", None)
                    if callable(clear):
                        clear(tid)
                    else:
                        thread_models.pop(tid, None)
    def prune_thread_models(
        self,
        *,
        provider_name: str | None = None,
        user_ids: Collection[int] | None = None,
    ) -> None:
        """Public entry point to prune stale/disallowed thread model selections."""
        self._prune_stale_thread_models(provider_name=provider_name, user_ids=user_ids)
    async def _reload_agent(self, agent_id: str) -> None:
        assert self._harness_manager is not None
        async with self._lifecycle_lock_for(agent_id):
            self._bootstrap_graph_refresh_pending.discard(agent_id)
            row = self._repos.agent_repo.get(agent_id)
            if not row or not row.enabled or row.last_state == "stopped":
                await asyncio.to_thread(self._quiesce_octop_memory, agent_id)
                await self._harness_manager.aremove_agent(agent_id)
                return
            if self._harness_manager.shared_factory is None:
                return
            self._invalidate_mcp_cache_for_agent(row)
            try:
                cfg, metadata, tags, user_display = self._agent_runtime_bundle(row)
                entry = await self._harness_manager.arebuild_agent(
                    agent_id,
                    cfg,
                    metadata=metadata,
                    tags=tags,
                )
                await self._post_start_agent(row, entry.agent, cfg, user_display=user_display)
                self._repos.agent_repo.set_state(agent_id, "running", error=None)
            except Exception as exc:
                recovered = self._octop_harness_or_none(agent_id)
                if recovered is not None and self._is_already_registered_error(exc):
                    self._repos.agent_repo.set_state(agent_id, "running", error=None)
                    logger.warning(
                        "Agent %s reload raced; keeping existing registry entry",
                        agent_id,
                    )
                    return
                logger.exception("Background reload failed for agent %s", agent_id)
                self._repos.agent_repo.set_state(
                    agent_id,
                    "failed",
                    error=format_agent_start_error(exc),
                )
    def _schedule_reload(self, agent_id: str) -> None:
        """Queue a background harness reload; coalesces rapid successive updates."""
        self._reload_dirty.add(agent_id)
        if self._reload_worker_running.get(agent_id):
            return
        self._reload_worker_running[agent_id] = True
        asyncio.create_task(self._reload_worker(agent_id), name=f"reload-agent-{agent_id}")
    async def _reload_worker(self, agent_id: str) -> None:
        try:
            while agent_id in self._reload_dirty:
                self._reload_dirty.discard(agent_id)
                try:
                    await self._reload_agent(agent_id)
                except Exception:
                    logger.exception("Background reload failed for agent %s", agent_id)
                if agent_id not in self._reload_dirty:
                    break
        finally:
            self._reload_worker_running[agent_id] = False
            if agent_id in self._reload_dirty:
                self._schedule_reload(agent_id)
