"""Memory quiesce, store reclaim, archive and invocation tracking mixin."""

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


class MaintenanceMixin:
    def _quiesce_octop_memory(self, agent_id: str) -> None:
        """Stop memory GC before the harness closes the SQLite backend.

        ``octop-memory`` runs lifecycle GC on a daemon thread. Closing the
        store while ``list_candidates`` is in flight segfaults (Linux live CI
        and Windows unit tests with a real HarnessAgentManager).
        """
        hm = self._harness_manager
        if hm is None:
            return
        try:
            entry = hm.get_agent(agent_id)
        except KeyError:
            return
        agent = getattr(entry, "agent", entry)
        runtime = getattr(agent, "_memory_runtime", None)
        mw = getattr(runtime, "_middleware", None) if runtime is not None else None
        if mw is None:
            return
        shutdown = getattr(mw, "shutdown", None)
        if callable(shutdown):
            with suppress(Exception):
                shutdown()
        self._wait_memory_maintenance_idle(mw)
    async def restore_memory_store(
        self, agent_id: str, memory: Any, operation: Callable[[], dict[str, Any]], *, locale: str
    ) -> dict[str, Any]:
        """Drain and recreate only this expert; caller owns its turn reservation."""
        from octop_harness.memory.store import shared_memory_store

        from octop.i18n import tr

        assert self._harness_manager is not None
        async with self._lifecycle_lock_for(agent_id):
            agent = self.get_agent(agent_id)
            runtime = agent._memory_runtime
            if runtime.memory is not memory:
                raise ValueError(tr("memory_storage.restore_changed", locale))
            key = runtime._memory_key
            if key is not None and shared_memory_store().refs(key) != 1:
                raise ValueError(tr("memory_storage.shared_sqlite", locale))
            mw = runtime._middleware
            pause_background = getattr(mw, "pause_background", None)
            if not callable(pause_background):
                raise ValueError(tr("memory_storage.incompatible", locale))
            pause = pause_background(timeout=120)
            draining = asyncio.create_task(asyncio.to_thread(pause.__enter__))
            try:
                await asyncio.shield(draining)
            except asyncio.CancelledError:
                await draining
                await asyncio.to_thread(pause.__exit__, None, None, None)
                raise
            removed = False
            try:
                row = self.get_row(agent_id)
                if row is None:
                    raise ValueError(tr("memory_storage.restore_changed", locale))
                cfg, metadata, tags, user_display = self._agent_runtime_bundle(row)
                removed = True
                await self._harness_manager.aremove_agent(agent_id)
                if runtime.memory is not None or (
                    key is not None and shared_memory_store().peek(key) is not None
                ):
                    raise ValueError(tr("memory_storage.restore_changed", locale))
                worker = asyncio.create_task(asyncio.to_thread(operation))
                try:
                    return await asyncio.shield(worker)
                except asyncio.CancelledError:
                    await worker
                    raise
            finally:
                try:
                    if removed:
                        try:
                            assert row is not None
                            entry = await self._harness_manager.acreate_agent(
                                cfg,
                                agent_id=agent_id,
                                metadata=metadata,
                                tags=tags,
                                init_workspace=False,
                            )
                            await self._post_start_agent(
                                row, entry.agent, cfg, user_display=user_display
                            )
                            self._repos.agent_repo.set_state(agent_id, "running", error=None)
                        except Exception as exc:
                            self._repos.agent_repo.set_state(
                                agent_id, "failed", error=format_agent_start_error(exc)
                            )
                            raise ValueError(
                                tr("memory_storage.restore_reload_failed", locale)
                            ) from exc
                finally:
                    await asyncio.to_thread(pause.__exit__, None, None, None)
    @staticmethod
    def _wait_memory_maintenance_idle(mw: object, *, timeout: float = 5.0) -> None:
        deadline = time.monotonic() + timeout
        lock = getattr(mw, "_maintenance_running", None)
        while time.monotonic() < deadline:
            named_busy = any(
                thread.is_alive() and thread.name == "hm-maintenance"
                for thread in threading.enumerate()
            )
            lock_busy = isinstance(lock, type(threading.Lock())) and lock.locked()
            if not named_busy and not lock_busy:
                return
            time.sleep(0.05)
        if isinstance(lock, type(threading.Lock())):
            acquired = lock.acquire(timeout=max(0.0, deadline - time.monotonic()))
            if acquired:
                lock.release()
    async def save_manual_memory_document(self, agent_id: str, filename: str, content: str) -> None:
        """Serialize owner edits with document review and lifecycle changes."""
        if filename not in {"USER.md", "MEMORY.md"}:
            raise ValueError("Unsupported manual memory document")
        async with self._lifecycle_lock_for(agent_id):
            workspace = await asyncio.to_thread(self.workspace_for_agent, agent_id)
            if workspace is None:
                raise self._unavailable_error(agent_id)
            await workspace.awrite_text(filename, content, force=True)
    async def review_manual_memory_documents(self, agent_id: str) -> dict[str, Any]:
        """Review current files, including for stopped agents, without changing session snapshots."""
        async with self._lifecycle_lock_for(agent_id):
            if self.memory_slim.busy and self.memory_slim.status(agent_id) is not None:
                raise OctopError.localized(ErrorCode.AGENT_BUSY)
            workspace = await asyncio.to_thread(self.workspace_for_agent, agent_id)
            if workspace is None:
                raise self._unavailable_error(agent_id)
            documents = {}
            for filename in ("USER.md", "MEMORY.md"):
                data = await workspace.adownload_bytes(filename)
                documents[filename] = data.decode("utf-8") if data is not None else ""

            def run() -> dict[str, Any]:
                from octop_harness.llm.factory import ChatModelFactory
                from octop_harness.memory.runtime import MemoryRuntime

                temporary = None
                owned_factory = None
                try:
                    try:
                        service = self.get_agent(agent_id)._memory_runtime.service
                    except OctopError:
                        row = self.get_row(agent_id)
                        if row is None:
                            raise self._unavailable_error(agent_id) from None
                        cfg = self._build_harness_config(row)
                        if not cfg.memory_enabled:
                            return {"status": "disabled"}
                        factory = (
                            self._harness_manager.shared_factory
                            if self._harness_manager is not None
                            else None
                        )
                        if factory is None:
                            factory = owned_factory = ChatModelFactory(
                                cfg.providers, agent_config=cfg
                            )
                        temporary = MemoryRuntime(
                            config=cfg,
                            workspace_path=Path(cfg.workspace_dir),
                            model_factory=factory,
                            workspace=workspace,
                        )
                        service = temporary.service
                    if service is None:
                        return {"status": "disabled"}

                    def current() -> bool:
                        return all(
                            (workspace.download_bytes(name) or b"").decode("utf-8") == body
                            for name, body in documents.items()
                        )

                    return dict(service.reconcile_manual_documents(documents, is_current=current))
                finally:
                    if temporary is not None:
                        temporary.close()
                    if owned_factory is not None:
                        owned_factory.close()

            worker = asyncio.create_task(asyncio.to_thread(run))
            try:
                return await asyncio.shield(worker)
            except asyncio.CancelledError:
                await worker
                raise
    async def delete_thread_checkpoint(
        self, agent_id: str, thread_id: str, *, reclaim: bool = True
    ) -> None:
        """Delete a thread's conversation data from the checkpoint store.

        Uses the live harness checkpointer when the agent is loaded.
        Otherwise opens the configured SQLite or Postgres memory store
        directly, so a restart does not skip the delete. Raises
        ``CHECKPOINT_DELETE_FAILED`` when persisted data could not be
        removed. Returns normally when the store has nothing for this
        thread. Callers should invoke this *before* removing their own
        thread row, so a failure leaves the thread visible and retryable.

        ``reclaim=False`` skips the incremental SQLite vacuum. Delete-only
        uses that so the request itself does not vacuum.
        """
        row = self.get_row(agent_id)
        harness = None
        try:
            harness = self.get_agent(agent_id)
        except OctopError as exc:
            if exc.code == ErrorCode.AGENT_NOT_FOUND or row is None:
                raise
            harness = None
        live_error: Exception | None = None
        if harness is not None:
            adelete = getattr(harness, "adelete_thread", None)
            if adelete is not None:
                try:
                    await adelete(thread_id)
                except OctopError:
                    raise
                except Exception as exc:
                    live_error = exc
        if row is None:
            if live_error is not None:
                raise OctopError(
                    ErrorCode.CHECKPOINT_DELETE_FAILED,
                    f"could not delete conversation data for thread {thread_id!r}",
                ) from live_error
            return
        try:
            await asyncio.to_thread(
                self._delete_thread_from_store, agent_id, thread_id, row, reclaim
            )
        except OctopError:
            if live_error is not None:
                raise OctopError(
                    ErrorCode.CHECKPOINT_DELETE_FAILED,
                    f"could not delete conversation data for thread {thread_id!r}",
                ) from live_error
            raise
    def _delete_thread_from_store(
        self, agent_id: str, thread_id: str, row: Any, reclaim: bool = True
    ) -> None:
        from octop.infra.agents.memory.thread_cleanup import (  # noqa: PLC0415
            delete_thread_from_agent_stores,
            workspace_for_agent_row,
        )

        cfg = self._agent_config_dict(row)
        workspace = workspace_for_agent_row(row, paths=self._paths)
        delete_thread_from_agent_stores(
            agent_id=agent_id,
            thread_id=thread_id,
            cfg=cfg,
            octop_config=self._config,
            workspace_dir=workspace,
            paths=self._paths,
            reclaim=reclaim,
        )
    def _reclaim_thread_store(self, agent_id: str, thread_id: str, row: Any) -> None:
        if row is None:
            return
        from octop.infra.agents.memory.thread_cleanup import (  # noqa: PLC0415
            reclaim_stored_thread,
            workspace_for_agent_row,
        )

        reclaim_stored_thread(
            agent_id=agent_id,
            thread_id=thread_id,
            cfg=self._agent_config_dict(row),
            octop_config=self._config,
            workspace_dir=workspace_for_agent_row(row, paths=self._paths),
        )
    def schedule_store_reclaim(self, agent_id: str) -> None:
        """Shrink this agent's database after it is idle.

        Used when compact-now could not run, and when the idle sweep finds
        a large freelist. Delete-only does not call this.
        """
        self._reclaim_pending.add(agent_id)
        self._ensure_reclaim_task()
    def schedule_idle_reclaim_sweep(self) -> None:
        """Queue loaded stores whose freelist is already large enough to compact."""
        try:
            loop = asyncio.get_running_loop()
        except RuntimeError:
            return
        current = self._reclaim_sweep_task
        if current is not None and not current.done():
            return
        self._reclaim_sweep_task = loop.create_task(
            self._sweep_bloated_stores(), name="store-reclaim-sweep"
        )
    async def compact_agent_database(self, agent_id: str, *, wait_s: float = 60) -> bool:
        """Rebuild the database now. False means it was deferred until idle."""
        deadline = time.monotonic() + wait_s
        while True:
            if self._try_acquire_reclaim(agent_id):
                try:
                    done = await asyncio.to_thread(self._compact_agent_database_sync, agent_id)
                finally:
                    self._release_reclaim(agent_id)
                if done:
                    self._reclaim_pending.discard(agent_id)
                    return True
                self.schedule_store_reclaim(agent_id)
                return False
            if time.monotonic() >= deadline:
                self.schedule_store_reclaim(agent_id)
                return False
            await asyncio.sleep(0.25)
    def _try_acquire_reclaim(self, agent_id: str) -> bool:
        if (
            self.is_agent_active(agent_id)
            or self._invocation_waiters.get(agent_id, 0) > 0
            or agent_id in self._reclaim_holds
            or agent_id in self._history_backfills
        ):
            return False
        self._reclaim_holds[agent_id] = asyncio.Event()
        if self.is_agent_active(agent_id) or self._invocation_waiters.get(agent_id, 0) > 0:
            self._release_reclaim(agent_id)
            return False
        return True
    def _release_reclaim(self, agent_id: str) -> None:
        event = self._reclaim_holds.pop(agent_id, None)
        if event is not None:
            event.set()
    def _ensure_reclaim_task(self) -> None:
        if self._reclaim_wake is None:
            self._reclaim_wake = asyncio.Event()
        self._reclaim_wake.set()
        task = self._reclaim_task
        if task is not None and not task.done():
            return
        try:
            loop = asyncio.get_running_loop()
        except RuntimeError:
            return
        self._reclaim_task = loop.create_task(self._reclaim_pending_loop(), name="store-reclaim")
    async def _sweep_bloated_stores(self) -> None:
        try:
            queued = await asyncio.to_thread(self._queue_bloated_sqlite_stores)
            if queued:
                self._ensure_reclaim_task()
        finally:
            current = asyncio.current_task()
            if self._reclaim_sweep_task is current:
                self._reclaim_sweep_task = None
    def _queue_bloated_sqlite_stores(self) -> int:
        from octop.infra.agents.memory.thread_cleanup import (  # noqa: PLC0415
            RECLAIM_MIN_FREELIST_BYTES,
            agent_config_from_row,
            agent_sqlite_freelist_bytes,
            workspace_for_agent_row,
        )

        queued = 0
        for row in self._repos.agent_repo.list_all(include_disabled=True):
            try:
                nbytes = agent_sqlite_freelist_bytes(
                    agent_id=row.agent_id,
                    cfg=agent_config_from_row(row),
                    octop_config=self._config,
                    workspace_dir=workspace_for_agent_row(row, paths=self._paths),
                    paths=self._paths,
                )
            except Exception:
                logger.warning("freelist scan failed agent=%s", row.agent_id, exc_info=True)
                continue
            if nbytes < RECLAIM_MIN_FREELIST_BYTES:
                continue
            self._reclaim_pending.add(row.agent_id)
            queued += 1
        return queued
    async def _reclaim_pending_loop(self) -> None:
        try:
            while self._reclaim_pending:
                finished_one = False
                for agent_id in list(self._reclaim_pending):
                    if not self._try_acquire_reclaim(agent_id):
                        continue
                    try:
                        done = await asyncio.to_thread(self._compact_agent_database_sync, agent_id)
                    except Exception:
                        logger.warning("idle compact failed agent=%s", agent_id, exc_info=True)
                        done = False
                    finally:
                        self._release_reclaim(agent_id)
                    if done:
                        self._reclaim_pending.discard(agent_id)
                        finished_one = True
                if not self._reclaim_pending:
                    break
                if finished_one:
                    continue
                wake = self._reclaim_wake
                if wake is None:
                    await asyncio.sleep(30)
                    continue
                wake.clear()
                try:
                    await asyncio.wait_for(wake.wait(), timeout=30)
                except TimeoutError:
                    continue
        finally:
            current = asyncio.current_task()
            if self._reclaim_task is current:
                self._reclaim_task = None
            if self._reclaim_pending and (self._reclaim_task is None or self._reclaim_task.done()):
                self._ensure_reclaim_task()
    def _compact_agent_database_sync(self, agent_id: str) -> bool:
        from octop.infra.agents.memory.thread_cleanup import (  # noqa: PLC0415
            agent_config_from_row,
            compact_agent_store_file,
            compact_live_sqlite,
            workspace_for_agent_row,
        )

        row = self.get_row(agent_id)
        if row is None:
            return True
        harness = self._octop_harness_or_none(agent_id)
        if harness is not None:
            memory = getattr(getattr(harness, "_memory_runtime", None), "memory", None)
            if memory is None:
                return True
            return compact_live_sqlite(memory)
        return compact_agent_store_file(
            agent_id=agent_id,
            cfg=agent_config_from_row(row),
            octop_config=self._config,
            workspace_dir=workspace_for_agent_row(row, paths=self._paths),
        )
    def is_agent_active(self, agent_id: str) -> bool:
        """Whether the agent is currently executing a user-visible invocation."""
        return self._active_invocations.get(agent_id, 0) > 0
    def try_begin_history_backfill(self, agent_id: str) -> bool:
        """Reserve an idle agent for one history backfill without racing a new turn."""
        if (
            self.is_agent_active(agent_id)
            or self._invocation_waiters.get(agent_id, 0) > 0
            or agent_id in self._history_backfills
        ):
            return False
        self._history_backfills[agent_id] = asyncio.Event()
        return True
    def end_history_backfill(self, agent_id: str) -> None:
        """Release one history-backfill reservation and wake waiting invocations."""
        event = self._history_backfills.pop(agent_id, None)
        if event is not None:
            event.set()
    async def _begin_invocation(self, agent_id: str) -> None:
        self._invocation_waiters[agent_id] = self._invocation_waiters.get(agent_id, 0) + 1
        try:
            while True:
                event = self._history_backfills.get(agent_id) or self._reclaim_holds.get(agent_id)
                if event is None:
                    break
                await event.wait()
        finally:
            waiting = self._invocation_waiters.get(agent_id, 1) - 1
            if waiting > 0:
                self._invocation_waiters[agent_id] = waiting
            else:
                self._invocation_waiters.pop(agent_id, None)
        self._active_invocations[agent_id] = self._active_invocations.get(agent_id, 0) + 1
    def _end_invocation(self, agent_id: str) -> None:
        active = self._active_invocations.get(agent_id, 1) - 1
        if active > 0:
            self._active_invocations[agent_id] = active
        else:
            self._active_invocations.pop(agent_id, None)
            if agent_id in self._reclaim_pending:
                self._ensure_reclaim_task()
            # A sandbox only keeps its workspace in the writable layer; mirror it
            # after the turn so a rebuild on another node can restore it.
            self._schedule_workspace_archive(agent_id)
    def schedule_workspace_archive(self, agent_id: str) -> None:
        """Archive a CubeSandbox workspace in the background, coalescing overlaps.

        Runs after a turn or workspace file mutation, so it never delays the
        reply or upload response. If an archive is already in flight for this
        agent, marks it dirty so one follow-up pass runs after the current pass
        finishes. Backends without ``archive_workspace`` (local, docker,
        filesystem) are skipped silently.
        """
        if self._workspace_archiver(agent_id) is None:
            return
        dirty = getattr(self, "_archive_dirty", None)
        if dirty is None:
            dirty = set()
            self._archive_dirty = dirty
        if agent_id in self._archive_tasks:
            dirty.add(agent_id)
            return

        async def _run() -> None:
            try:
                while True:
                    dirty.discard(agent_id)
                    current = self._workspace_archiver(agent_id)
                    if current is None:
                        return
                    try:
                        await asyncio.to_thread(current)
                    except Exception:  # noqa: BLE001 - never fail a turn over a mirror
                        logger.warning("workspace archive failed for %s", agent_id, exc_info=True)
                        return
                    if agent_id not in dirty:
                        return
            finally:
                self._archive_tasks.pop(agent_id, None)

        self._archive_tasks[agent_id] = asyncio.get_running_loop().create_task(_run())
    def _schedule_workspace_archive(self, agent_id: str) -> None:
        self.schedule_workspace_archive(agent_id)
    def _workspace_archiver(self, agent_id: str) -> Callable[[], int] | None:
        """Return the backend's archive callable, if this agent runs in a sandbox."""
        if self._harness_manager is None:
            return None
        try:
            agent = self._harness_manager.get_agent(agent_id).agent
        except Exception:  # noqa: BLE001 - agent may be reloading or gone
            return None
        backend = getattr(agent, "backend", None)
        if not getattr(backend, "archives_workspace", False):
            default = getattr(backend, "default", None)
            if not getattr(default, "archives_workspace", False):
                return None
            backend = default
        archive = getattr(backend, "archive_workspace", None)
        return archive if callable(archive) else None
    @asynccontextmanager
    async def _track_invocation(self, agent_id: str) -> AsyncIterator[None]:
        await self._begin_invocation(agent_id)
        try:
            yield
        finally:
            self._end_invocation(agent_id)
