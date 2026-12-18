"""AgentManager — process-wide singleton managing all HarnessAgent instances."""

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

logger = logging.getLogger(__name__)
_BUILTIN_MCP_FAILURE_COOLDOWN_S = 60.0

install_acp_permission_queue()
install_acp_tool_titles()
install_acp_file_edits()


def _model_retry_on_failure(
    exc: Exception,
    *,
    agent_id: str = "",
    manager: AgentManager | None = None,
) -> str:
    # Legacy formatter for callers that explicitly request a recovery prompt.
    # Active agents use on_failure="error"; their entry points log the exception.
    from octop.i18n.domains.stream import exception_display_message, model_retry_failure_prompt
    from octop.infra.agents.security.hitl_session import current_hitl_thread_id
    from octop.infra.metrics import METRICS
    from octop.infra.utils.turn_failure import current_turn_model, log_turn_failure

    thread_id = current_hitl_thread_id() or ""
    model = current_turn_model()
    if not model and manager is not None and agent_id and thread_id:
        with suppress(Exception):
            model = manager.get_thread_model(agent_id, thread_id) or ""
    if not model and manager is not None and agent_id:
        with suppress(Exception):
            row = manager.get_row(agent_id)
            if row is not None:
                model = (row.default_model or "").strip()
    log_turn_failure(
        "model_retry",
        detail=exception_display_message(exc),
        agent_id=agent_id,
        thread_id=thread_id,
        model=model,
        exc=exc,
        level=logging.ERROR,
    )
    METRICS.inc("stream_errors_total")
    return model_retry_failure_prompt(exc, "en")


# Bounded parallelism for awaited provider/active-model reload batches.
_PROVIDER_RELOAD_CONCURRENCY = 6
# One hung remote backend must not block ``octop run`` from serving HTTP.
_AGENT_BOOT_START_TIMEOUT = 60.0

_AGENT_STATES_NEEDING_MODEL_RELOAD = frozenset({"failed", "created"})

_HARNESS_AGENT_CONFIG_FIELDS = frozenset(item.name for item in fields(HarnessAgentConfig))


def _reject_shared_memory_namespace(rows: list[Any], agent_id: str) -> None:
    """Refuse an id whose normalized memory name is already in use."""
    from octop.infra.agents.memory.thread_cleanup import memory_namespace

    target = memory_namespace(agent_id)
    for row in rows:
        other = str(row.agent_id)
        if other != agent_id and memory_namespace(other) == target:
            raise OctopError(
                ErrorCode.AGENT_ID_TAKEN,
                f"agent id {agent_id!r} collides with an existing agent",
            )


def skills_disabled_set(cfg: dict[str, Any]) -> set[str]:
    """Return the set of disabled skill slugs from agent config.

    Opt-in built-ins count as disabled until the agent's ``skills_enabled`` lists them.
    """
    from octop.infra.agents.builtin_skills import effective_skills_disabled  # noqa: PLC0415

    return effective_skills_disabled(cfg)


def tools_disabled_set(cfg: dict[str, Any]) -> set[str]:
    """Return disabled built-in tool names from agent config (critical stripped)."""
    from octop.infra.agents.settings.tool_catalog import tools_disabled_set as _tools_disabled_set

    return _tools_disabled_set(cfg)


def skill_package_ids_list(cfg: dict[str, Any]) -> list[str]:
    """Return non-empty skill package ids from agent config."""
    raw = cfg.get("skill_package_ids")
    if not isinstance(raw, list):
        return []
    return [str(item) for item in raw if str(item).strip()]


def _stored_id_list(value: Any) -> list[str]:
    """Normalize a persisted id list, whether it is already a list or JSON text."""
    if isinstance(value, list):
        return [str(item) for item in value if str(item).strip()]
    if isinstance(value, str) and value.strip():
        try:
            parsed = json.loads(value)
        except (json.JSONDecodeError, TypeError):
            return []
        if isinstance(parsed, list):
            return [str(item) for item in parsed if str(item).strip()]
    return []


def _memory_aux_model_settings(
    effective_aux_model: str | None,
    supported_fields: frozenset[str],
    is_ref_usable: Callable[[str], bool] | None,
) -> dict[str, Any]:
    """Map the effective ``aux_model`` ref onto both harness extraction tiers.

    A stale ref (provider deleted / model disabled since it was saved) is
    dropped with a warning so extraction falls back to the default model
    instead of failing at call time.
    """
    if (
        not isinstance(effective_aux_model, str)
        or not effective_aux_model.strip()
        or "memory_aux_light_model" not in supported_fields
        or "memory_aux_heavy_model" not in supported_fields
    ):
        return {}
    ref = effective_aux_model.strip()
    if is_ref_usable is not None and not is_ref_usable(ref):
        logger.warning(
            "memory aux_model %r no longer usable; falling back to the default model",
            ref,
        )
        return {}
    # One user-chosen model drives both extraction tiers.
    return {"memory_aux_light_model": ref, "memory_aux_heavy_model": ref}


def _supports_memory_extract_rules(supported_fields: frozenset[str]) -> bool:
    return {"memory_extract_keep_rules", "memory_extract_skip_rules"} <= supported_fields and bool(
        getattr(MemoryService, "supports_extraction_rules", False)
    )


def memory_extract_supported_options() -> list[str]:
    """Call options supported by the installed harness, for the settings UI."""
    fields = {
        "memory_capture_enabled": "memory_capture_enabled",
        "memory_recall_inject_enabled": "memory_recall_inject_enabled",
        "extract_max_tokens": "memory_extract_max_tokens",
        "extract_light_timeout_s": "memory_aux_light_timeout_s",
        "extract_heavy_timeout_s": "memory_aux_heavy_timeout_s",
        "extract_thinking": "memory_aux_thinking",
        "extract_extra_body": "memory_aux_extra_body",
        "extract_max_retries": "memory_aux_max_retries",
        "extract_retry_backoff_s": "memory_aux_retry_backoff_s",
    }
    supported = [key for key, field in fields.items() if field in _HARNESS_AGENT_CONFIG_FIELDS]
    if _supports_memory_extract_rules(_HARNESS_AGENT_CONFIG_FIELDS):
        supported.append("extract_rules")
    return supported


def _memory_extract_settings(
    cfg: dict[str, Any],
    *,
    supported_fields: frozenset[str] = _HARNESS_AGENT_CONFIG_FIELDS,
    is_ref_usable: Callable[[str], bool] | None = None,
    reasoning_for_ref: Callable[[str], dict[str, Any] | None] | None = None,
    global_defaults: GlobalMemoryDefaults | None = None,
) -> dict[str, Any]:
    """Extract the ``memory`` config section into HarnessAgentConfig kwargs.

    Mirrors the shape written by the dashboard's ``PUT .../memory/extract-config``
    endpoint, overlaid onto *global_defaults* for inherited fields. Only
    recognized keys are forwarded; anything missing falls through to
    HarnessAgentConfig's own defaults, so an agent with no ``memory`` section
    and empty global defaults behaves exactly as before.
    """
    raw_mem = cfg.get("memory")
    mem = raw_mem if isinstance(raw_mem, dict) else {}
    effective = resolve_effective_memory_defaults(mem, global_defaults)
    out: dict[str, Any] = _memory_aux_model_settings(
        effective.effective_aux_model, supported_fields, is_ref_usable
    )
    ref = out.get("memory_aux_light_model")
    if (
        ref
        and reasoning_for_ref is not None
        and "memory_aux_extra_body" in supported_fields
        and mem.get("extract_thinking", "auto") in ("auto", "off")
    ):
        capability = reasoning_for_ref(ref)
        if capability and capability.get("toggle"):
            # Models such as HY4 can spend the entire extraction budget on thinking.
            options = reasoning_request_parameters(capability, mode="disabled", effort=None)
            if provider_body := options.get("extra_body"):
                out["memory_aux_extra_body"] = provider_body
    if _supports_memory_extract_rules(supported_fields):
        if effective.effective_keep_rules:
            out["memory_extract_keep_rules"] = effective.effective_keep_rules
        if effective.effective_skip_rules:
            out["memory_extract_skip_rules"] = effective.effective_skip_rules
    if not mem:
        return out
    for key in ("memory_enabled", "memory_capture_enabled", "memory_recall_inject_enabled"):
        if key in supported_fields and isinstance(mem.get(key), bool):
            out[key] = mem[key]
    if "memory_extract_on_session_end" in supported_fields and isinstance(
        mem.get("extract_on_session_end"), bool
    ):
        out["memory_extract_on_session_end"] = mem["extract_on_session_end"]
    mode = mem.get("extract_trigger_mode")
    if mode in ("idle", "interval") and "memory_extract_trigger_mode" in supported_fields:
        out["memory_extract_trigger_mode"] = mode
    for src, dst in (
        ("extract_idle_seconds", "memory_extract_idle_seconds"),
        ("extract_interval_seconds", "memory_extract_interval_seconds"),
    ):
        val = mem.get(src)
        if (
            dst in supported_fields
            and isinstance(val, int | float)
            and not isinstance(val, bool)
            and val > 0
        ):
            out[dst] = float(val)

    # Aux-call options (#1360): read timeouts per tier, an extraction output
    # budget, and vendor request extras for the aux LLM. Forward-compat: only
    # forwarded when the installed octop-harness knows the field.
    for src, dst in (
        ("extract_light_timeout_s", "memory_aux_light_timeout_s"),
        ("extract_heavy_timeout_s", "memory_aux_heavy_timeout_s"),
    ):
        val = mem.get(src)
        if (
            dst in supported_fields
            and isinstance(val, int | float)
            and not isinstance(val, bool)
            and val > 0
        ):
            # Older API versions accepted timeouts beyond harness limits.
            out[dst] = max(30.0, min(3600.0, float(val)))
    max_tokens = mem.get("extract_max_tokens")
    if (
        "memory_extract_max_tokens" in supported_fields
        and isinstance(max_tokens, int)
        and not isinstance(max_tokens, bool)
        and max_tokens > 0
    ):
        out["memory_extract_max_tokens"] = max(128, min(65536, max_tokens))
    thinking = mem.get("extract_thinking")
    if thinking in ("auto", "off", "on") and "memory_aux_thinking" in supported_fields:
        out["memory_aux_thinking"] = thinking
    for src, dst in (
        ("extract_max_retries", "memory_aux_max_retries"),
        ("extract_retry_backoff_s", "memory_aux_retry_backoff_s"),
    ):
        value = mem.get(src)
        if (
            dst in supported_fields
            and isinstance(value, int | float)
            and not isinstance(value, bool)
        ):
            out[dst] = value
    extra_body = mem.get("extract_extra_body")
    has_aux_override = bool(effective.effective_aux_model)
    if (
        "memory_aux_extra_body" in supported_fields
        and isinstance(extra_body, dict)
        and extra_body
        and (not has_aux_override or "memory_aux_light_model" in out)
    ):
        out["memory_aux_extra_body"] = {**out.get("memory_aux_extra_body", {}), **extra_body}

    # octop-harness 0.9.5 predates the interval trigger fields. Keep
    # hot reload working against that release and approximate interval mode
    # with its per-session idle watchdog until a newer harness is installed.
    if (
        mode == "interval"
        and "memory_extract_trigger_mode" not in supported_fields
        and "memory_extract_idle_seconds" in supported_fields
    ):
        interval = mem.get("extract_interval_seconds")
        if isinstance(interval, int | float) and not isinstance(interval, bool) and interval > 0:
            out["memory_extract_idle_seconds"] = float(interval)
        logger.warning(
            "Installed octop-harness lacks interval memory extraction; "
            "falling back to the idle watchdog for this agent"
        )
    return out


def _resolve_memory_backend_kwargs(
    cfg: dict[str, Any],
    *,
    workspace_dir: Any,
    config: Any,
) -> dict[str, Any]:
    return memory_backend_from_agent_config(cfg, octop_config=config, workspace_dir=workspace_dir)


async def _fill_missing_subagent_colors(agent: Any, rows: list[dict[str, Any]]) -> None:
    """Copy ``color`` from workspace frontmatter when harness omitted it."""
    missing = [row for row in rows if not str(row.get("color") or "").strip() and row.get("path")]
    if not missing:
        return
    workspace = getattr(agent, "workspace", None)
    aread = getattr(workspace, "aread_text", None)
    if not callable(aread):
        return
    from octop.infra.utils.frontmatter import parse_frontmatter

    for row in missing:
        path = str(row.get("path") or "")
        try:
            text = await aread(path)
        except (OSError, TypeError, ValueError):
            continue
        if not isinstance(text, str) or not text:
            continue
        meta, _body = parse_frontmatter(text)
        color = str(meta.get("color") or "").strip()
        if color:
            row["color"] = color


# ---------------------------------------------------------------------------
# Data types
# ---------------------------------------------------------------------------

# Custom agent ids become workspace directory names (~/.octop/agents/<id>/),
# so restrict to a conservative slug charset — no separators, dots, or
# unicode — to keep every downstream path/URL usage safe.
_CUSTOM_AGENT_ID_RE = re.compile(r"^[a-zA-Z0-9][a-zA-Z0-9_-]{1,62}[a-zA-Z0-9]$")


def validate_custom_agent_id(agent_id: str) -> str:
    """Validate a user-supplied agent id; raise ``OctopError`` when invalid."""
    if not _CUSTOM_AGENT_ID_RE.fullmatch(agent_id):
        raise OctopError(
            ErrorCode.AGENT_ID_INVALID,
            "agent id must be 3-64 chars of letters/digits/underscore/hyphen, "
            "starting and ending with a letter or digit",
        )
    lowered = agent_id.lower()
    if lowered in _RESERVED_AGENT_IDS:
        raise OctopError(ErrorCode.AGENT_ID_INVALID, f"agent id {agent_id!r} is reserved")
    return agent_id


# Lowercase names that would collide with workspace-adjacent directories or
# well-known URL/route segments.
_RESERVED_AGENT_IDS = frozenset({"api", "admin", "agents", "experts"})


@dataclass
class AgentCreateSpec:
    """Input for :meth:`AgentManager.create`."""

    name: str
    agent_id: str | None = None
    user_id: int | None = None
    description: str | None = None
    persona_mbti: str | None = None
    default_model: str | None = None
    system_prompt: str | None = None
    icon: str | None = None
    template_name: str | None = None
    is_shared: bool = False
    icon_name: str | None = None
    icon_url: str | None = None
    color: str | None = None
    skill_package_ids: list[str] | None = None
    published_expert_id: str | None = None
    welcome_message: str | None = None
    knowledge_base_ids: list[str] | None = None
    mcp_servers: list[str] | None = None
    runtime_config: dict[str, Any] = field(default_factory=dict)
    config: dict[str, Any] = field(default_factory=dict)
    kind: str = "expert"
    member_ids: list[str] = field(default_factory=list)


def _sanitize_bound_mcp_tools(agent: Any) -> None:
    """Clamp MCP tool names already bound on *agent* to the 64-char LLM limit."""
    from octop.infra.agents.plugins.plugin_tool_names import sanitize_plugin_tool_names

    tools = list(getattr(agent, "_mcp_tools", []) or [])
    if not tools:
        return
    before = [str(getattr(t, "name", "")) for t in tools]
    sanitize_plugin_tool_names(tools)
    if before != [str(getattr(t, "name", "")) for t in tools]:
        agent.replace_mcp_tools(tools)


def _bind_custom_mcp_tools(
    agent: Any,
    name: str,
    tools: list[Any],
    *,
    user_id: int | None,
) -> None:
    """Attach custom MCP tools, replacing that server when another user owns the slot.

    A shared expert's harness has one short name. The owner's tools and a
    viewer's same-named server both land on ``{name}_*``, and ``append`` keeps
    the first set. Record who was bound so the next turn can swap.
    """
    prefix = f"{name}_"
    current_names: Any = getattr(agent, "_mcp_tool_name_set", frozenset())
    occupied = isinstance(current_names, frozenset) and any(
        isinstance(tool_name, str) and tool_name.startswith(prefix) for tool_name in current_names
    )
    if occupied:
        existing = getattr(agent, "_mcp_tools", None)
        kept = (
            [
                tool
                for tool in existing
                if not str(getattr(tool, "name", "") or "").startswith(prefix)
            ]
            if isinstance(existing, list)
            else []
        )
        agent.replace_mcp_tools([*kept, *tools])
    else:
        agent.append_mcp_tools(tools)
    if user_id is None:
        return
    book = getattr(agent, "_mcp_attached_user", None)
    attached: dict[str, int] = book if isinstance(book, dict) else {}
    attached[name] = user_id
    agent._mcp_attached_user = attached


# ---------------------------------------------------------------------------
# AgentManager
# ---------------------------------------------------------------------------



from octop.infra.agents.manager_lifecycle import LifecycleMixin
from octop.infra.agents.manager_maintenance import MaintenanceMixin
from octop.infra.agents.manager_backends import BackendsMixin
from octop.infra.agents.manager_mcp import McpMixin
from octop.infra.agents.manager_reload import ReloadMixin
from octop.infra.agents.manager_settings import SettingsMixin
from octop.infra.agents.manager_runtime import RuntimeMixin


class AgentManager(LifecycleMixin, MaintenanceMixin, BackendsMixin, McpMixin, ReloadMixin, SettingsMixin, RuntimeMixin):
    def __init__(
        self,
        *,
        repos: RepoBundle,
        paths: PathLayout,
        config: OctopConfig | None = None,
        expert_catalog: ExpertCatalog | None = None,
        plugin_manager: PluginManager | None = None,
    ) -> None:
        self._repos = repos
        self._paths = paths
        from octop.config import OctopConfig as _OctopConfig  # noqa: PLC0415

        self._config = config or _OctopConfig()
        self._expert_catalog = expert_catalog
        self._plugin_manager = plugin_manager
        self._cron_manager: CronManager | None = None
        self._proactive_scheduler: ProactiveCareScheduler | None = None
        self._on_agent_started: Callable[[str], Awaitable[None]] | None = None
        self._team_processor: Any | None = None
        self._hitl_session_store: HitlSessionPolicyStore | None = None
        from octop.infra.agents.teams import TeamJobTracker, TeamService

        self._team_jobs = TeamJobTracker()
        self._teams = TeamService(
            repos,
            self._team_jobs,
            workspace_for=self.workspace_for_agent,
        )
        self._harness_manager: HarnessAgentManager | None = None
        self.memory_slim = MemorySlimCoordinator(self)
        self._lock = asyncio.Lock()
        # Serialize start/reload per agent so parallel provider reloads cannot
        # double-register the same harness id ("already exists in the registry").
        self._agent_lifecycle_locks: dict[str, asyncio.Lock] = {}
        # Serialize harness execution per thread. Dashboard turns are queued by
        # the channel debounce lock, but POST /chat/hitl/resume (and cron)
        # drive the same checkpoint without it — two concurrent executions on
        # one thread interleave LangGraph checkpoint writes.
        self._thread_execution_locks: dict[tuple[str, str], asyncio.Lock] = {}
        self._active_invocations: dict[str, int] = {}
        # Background workspace archives of CubeSandbox turns (one task per agent).
        self._archive_tasks: dict[str, asyncio.Task[None]] = {}
        self._archive_dirty: set[str] = set()
        self._invocation_waiters: dict[str, int] = {}
        self._history_backfills: dict[str, asyncio.Event] = {}
        # Agents whose SQLite file should be rebuilt once they are idle.
        self._reclaim_pending: set[str] = set()
        self._reclaim_holds: dict[str, asyncio.Event] = {}
        self._reclaim_task: asyncio.Task[None] | None = None
        self._reclaim_sweep_task: asyncio.Task[None] | None = None
        self._reclaim_wake: asyncio.Event | None = None
        self._reload_dirty: set[str] = set()
        self._reload_worker_running: dict[str, bool] = {}
        self._bootstrap_graph_refresh_pending: set[str] = set()
        # Completion latch set by the bootstrap callback. Do not cache False:
        # the middleware can complete between dashboard polls.
        self._bootstrap_known: dict[str, bool] = {}
        # Chat user id used to resolve connectors when agent.user_id is NULL (shared agents).
        self._connector_user_override: dict[str, int] = {}
        self._langfuse = LangfuseSettingsStore(
            settings_repo=repos.settings_repo,
            secret_repo=repos.secret_repo,
        )
        self._cls_observability = ClsObservabilitySettingsStore(
            settings_repo=repos.settings_repo,
            secret_repo=repos.secret_repo,
        )
        self._decision = DecisionSettingsStore(
            settings_repo=repos.settings_repo,
            secret_repo=repos.secret_repo,
        )
        self._media_generation = MediaGenerationSettingsStore(
            settings_repo=repos.settings_repo,
            secret_repo=repos.secret_repo,
        )
        self._security = SecuritySettingsStore(settings_repo=repos.settings_repo)
        self._acp_settings = ACPSettingsStore(
            settings_repo=repos.settings_repo,
            agents_repo=repos.agent_repo,
        )
        self._tool_guard_rules = ToolGuardRulesStore(paths=paths, settings=repos.settings_repo)
        self._providers = ProviderStore(
            provider_repo=repos.provider_repo,
            paths=paths,
        )
        self._host_models = HostModelFactory()
        self._model_health = ModelHealthRegistry()
        self._connector_svc = ConnectorService(
            repo=repos.connector_repo,
            secret_repo=repos.secret_repo,
            settings_repo=repos.settings_repo,
            config=self._config,
        )
        # User-scoped custom MCP tools: (user_id, server_name, fingerprint) -> tools
        self._mcp_tool_cache: dict[tuple[int, str, str], list[Any]] = {}
        self._mcp_tool_cache_locks: dict[tuple[int, str], asyncio.Lock] = {}
        self._mcp_tool_cache_guard = asyncio.Lock()
        self._mcp_tool_cache_global_gen: int = 0
        self._mcp_tool_cache_user_gen: dict[int, int] = {}
        self._mcp_tool_cache_entry_gen: dict[tuple[int, str], int] = {}
        self._builtin_mcp_failures: dict[tuple[int, str], tuple[float, int | None, str]] = {}
        # Sanitized plugin tool name → original label (per agent, rebuilt on reload).
        self._plugin_tool_labels: dict[str, dict[str, str]] = {}
    def replace_persistence(self, repos: RepoBundle, config: OctopConfig) -> None:
        """Retarget repos/config and rebuild settings stores after control-plane rebind."""
        self._repos = repos
        self._config = config
        self._langfuse = LangfuseSettingsStore(
            settings_repo=repos.settings_repo,
            secret_repo=repos.secret_repo,
        )
        self._cls_observability = ClsObservabilitySettingsStore(
            settings_repo=repos.settings_repo,
            secret_repo=repos.secret_repo,
        )
        self._decision = DecisionSettingsStore(
            settings_repo=repos.settings_repo,
            secret_repo=repos.secret_repo,
        )
        self._media_generation = MediaGenerationSettingsStore(
            settings_repo=repos.settings_repo,
            secret_repo=repos.secret_repo,
        )
        self._security = SecuritySettingsStore(settings_repo=repos.settings_repo)
        self._acp_settings = ACPSettingsStore(
            settings_repo=repos.settings_repo,
            agents_repo=repos.agent_repo,
        )
        self._tool_guard_rules = ToolGuardRulesStore(
            paths=self._paths, settings=repos.settings_repo
        )
        self._providers = ProviderStore(
            provider_repo=repos.provider_repo,
            paths=self._paths,
        )
        self._connector_svc = ConnectorService(
            repo=repos.connector_repo,
            secret_repo=repos.secret_repo,
            settings_repo=repos.settings_repo,
            config=self._config,
        )
    def set_cron_manager(self, cron_manager: CronManager) -> None:
        """Attach the process-wide CronManager (must be set before boot())."""
        self._cron_manager = cron_manager
    def set_on_agent_started(self, callback: Callable[[str], Awaitable[None]] | None) -> None:
        """Run after an expert finishes loading. Used to deliver a pending channel intro."""
        self._on_agent_started = callback
    def set_proactive_scheduler(self, scheduler: ProactiveCareScheduler) -> None:
        """Attach the process-wide proactive-care scheduler (optional; used after create/delete)."""
        self._proactive_scheduler = scheduler
    def set_team_processor(self, team_processor: Any | None) -> None:
        """Attach harness TeamProcessor (GlobalProcessor); required before boot()."""
        self._team_processor = team_processor
        if self._harness_manager is not None:
            self._install_team_host_dispatch()
    def set_hitl_session_store(self, store: HitlSessionPolicyStore | None) -> None:
        """Attach the thread-scoped HITL bypass store (set before boot())."""
        self._hitl_session_store = store
    @property
    def teams(self) -> Any:
        return self._teams
    @property
    def providers(self) -> ProviderStore:
        return self._providers
    @property
    def host_models(self) -> HostModelFactory:
        """One-shot model access outside an agent turn."""
        return self._host_models
    @property
    def security(self) -> SecuritySettingsStore:
        return self._security
    @property
    def acp_settings(self) -> ACPSettingsStore:
        return self._acp_settings
    @property
    def tool_guard_rules(self) -> ToolGuardRulesStore:
        return self._tool_guard_rules
    @property
    def langfuse(self) -> LangfuseSettingsStore:
        return self._langfuse
    @property
    def cls_observability(self) -> ClsObservabilitySettingsStore:
        return self._cls_observability
    @property
    def decision(self) -> DecisionSettingsStore:
        return self._decision
    @property
    def media_generation(self) -> MediaGenerationSettingsStore:
        return self._media_generation
    @property
    def paths(self) -> PathLayout:
        return self._paths
    @property
    def harness_manager(self) -> HarnessAgentManager | None:
        return self._harness_manager
    @property
    def octop_config(self) -> OctopConfig:
        return self._config
    async def boot(self) -> None:
        from octop.infra.agents.middleware.subagent_model_access import (  # noqa: PLC0415
            install_subagent_model_guard,
        )

        install_subagent_model_guard()
        self._tool_guard_rules.ensure_seeded()
        providers = self._providers.build_harness_configs()
        self._harness_manager = HarnessAgentManager(
            providers=providers,
            langfuse=self._resolve_observability_harness_config(),
            team_processor=self._team_processor,
            file_logging=False,
        )
        self._host_models.sync(providers)
        if self._harness_manager is not None:
            self._harness_manager.team.bind_peer_enrich(self._refresh_peer_entry)
            proc = self._team_processor
            if proc is not None:
                prepare = getattr(proc, "prepare_peer_session", None)
                after = getattr(proc, "record_peer_turn", None)
                if prepare is not None or after is not None:
                    self._harness_manager.team.bind_peer_session(prepare=prepare, after=after)
            self._install_team_host_dispatch()
            from octop.infra.agents.teams.team_manager import (  # noqa: PLC0415
                wire_shared_member_peers,
            )

            wire_shared_member_peers(
                self._harness_manager.team,
                load_agent=self.get_row,
                load_user=self._repos.user_repo.get,
                roster_visible=self._teams.viewer_may_run_roster_member,
            )
            self._harness_manager.set_security_policy(self._security.harness_policy())

        rows = self._repos.agent_repo.list_all(include_disabled=False)
        for row in rows:
            if row.last_state == "stopped":
                continue
            try:
                await asyncio.wait_for(
                    self._start_agent(row),
                    timeout=_AGENT_BOOT_START_TIMEOUT,
                )
            except TimeoutError:
                if self._octop_harness_or_none(row.agent_id) is not None:
                    self._repos.agent_repo.set_state(row.agent_id, "running", error=None)
                    logger.warning(
                        "Agent %s start exceeded %.0fs but is already registered",
                        row.agent_id,
                        _AGENT_BOOT_START_TIMEOUT,
                    )
                    continue
                logger.error(
                    "Agent %s start timed out after %.0fs; continuing boot",
                    row.agent_id,
                    _AGENT_BOOT_START_TIMEOUT,
                )
                self._repos.agent_repo.set_state(
                    row.agent_id,
                    "failed",
                    error=AGENT_START_TIMEOUT,
                )
    async def on_provider_changed(
        self,
        *,
        provider_name: str | None = None,
        active_model_changed: bool = False,
    ) -> None:
        """Sync harness factory from DB, then reload impacted agents (awaited).

        When *provider_name* or *active_model_changed* is set, only the impact set
        is rebuilt. With neither set (backup restore, OAuth, unknown), all enabled
        agents are rebuilt in parallel.
        """
        if self._harness_manager is None:
            return
        providers = self._providers.build_harness_configs()
        self._host_models.sync(providers)
        sync_providers_to_harness(
            self._harness_manager,
            providers,
            shared_factory=self._harness_manager.shared_factory,
        )
        self._prune_stale_thread_models(provider_name=provider_name)
        if self._harness_manager.shared_factory is None:
            return
        await self._reload_agents(
            self._provider_reload_impact_ids(
                provider_name=provider_name,
                active_model_changed=active_model_changed,
            )
        )
    async def prepare_chat_mcp(
        self,
        agent_id: str,
        names: list[str] | None,
        *,
        connector_user_id: int | None = None,
    ) -> list[str]:
        """Ensure requested MCP servers are configured and tools are loaded before chat.

        Custom MCP tools are loaded on demand and shared via a user-level cache.
        Built-in connectors still use reload_connectors when missing.

        Returns server names that still have no loaded tools after reload/retry.
        """
        if not names:
            return []
        from octop.infra.agents.teams import is_team_agent

        if is_team_agent(self.get_row(agent_id)):
            return []
        agent = self.get_agent(agent_id)
        row = self.get_row(agent_id)
        uid = self._connector_uid_for(row, connector_user_id=connector_user_id) if row else None
        if uid is None and connector_user_id is not None:
            uid = connector_user_id
        owner_raw = getattr(row, "user_id", None) if row is not None else None
        owner_id = owner_raw if isinstance(owner_raw, int) else None
        requested = list(names)
        aliases: dict[str, str] = {}
        if owner_id is not None and uid is not None and owner_id != uid:
            aliases = self._connector_svc.shared_custom_harness_aliases(owner_id)
            names = []
            for name in requested:
                mapped = aliases.get(name, name)
                if mapped not in names:
                    names.append(mapped)

        custom_configs: dict[str, Any] = {}
        load_user: dict[str, int] = {}
        if uid is not None:
            # Renew OAuth tokens that are about to expire, and flag the ones that
            # cannot be renewed, before building the specs the tools load from.
            for token_owner in {i for i in (uid, owner_id) if i is not None}:
                try:
                    await self._connector_svc.ensure_fresh_custom_servers(token_owner)
                except Exception:
                    logger.warning(
                        "prepare_chat_mcp agent=%s: custom MCP token refresh failed",
                        agent_id,
                        exc_info=True,
                    )
            custom_configs = self._connector_svc.custom_harness_configs(uid)
            load_user = dict.fromkeys(custom_configs, uid)
        # Tools stay cached on the agent after the first load, so a token that
        # lapsed since then is only caught by checking the stored status.
        awaiting_auth: set[str] = set()
        if uid is not None:
            try:
                awaiting_auth = {
                    str(item["server"])
                    for item in await self._connector_svc.auth_blocked_servers(
                        uid, requested, probe=False
                    )
                }
            except Exception:
                logger.warning(
                    "prepare_chat_mcp agent=%s: connector auth check failed",
                    agent_id,
                    exc_info=True,
                )
        if awaiting_auth:
            logger.info(
                "prepare_chat_mcp agent=%s: waiting for authorization %s",
                agent_id,
                sorted(awaiting_auth),
            )
            # Keep loading the rest. Callers that need every server still see
            # the blocked names in the returned list.
            mapped_blocked = {aliases.get(name, name) for name in awaiting_auth}
            names = [
                name for name in names if name not in awaiting_auth and name not in mapped_blocked
            ]
        if aliases and uid is not None and owner_id is not None:
            # Load the owner's spec when the turn asked for the shared server.
            # A viewer's own server with the same short name stays theirs unless
            # the collision-safe name was selected too.
            viewer_own = set(self._connector_svc.get_custom_servers(uid))
            owner_backed = {
                short
                for long_name, short in aliases.items()
                if long_name in requested or (short in requested and short not in viewer_own)
            }
            if owner_backed:
                owner_configs = self._connector_svc.custom_harness_configs(owner_id)
                for name in owner_backed:
                    spec = owner_configs.get(name)
                    if isinstance(spec, dict):
                        custom_configs[name] = spec
                        load_user[name] = owner_id

        tool_set: frozenset[str] = getattr(agent, "_mcp_tool_name_set", frozenset())
        attached_raw = getattr(agent, "_mcp_attached_user", None)
        attached: dict[str, int] = attached_raw if isinstance(attached_raw, dict) else {}
        missing_tools: list[str] = []
        for name in names:
            has_tools = any(tool_name.startswith(f"{name}_") for tool_name in tool_set)
            expected = load_user.get(name)
            if has_tools and (expected is None or attached.get(name) == expected):
                continue
            missing_tools.append(name)
        logger.info(
            "prepare_chat_mcp agent=%s connector_user_id=%s requested=%s tool_count=%d missing=%s",
            agent_id,
            connector_user_id,
            names,
            len(tool_set),
            missing_tools,
        )
        if not missing_tools:
            matched = sorted(t for t in tool_set if any(t.startswith(f"{n}_") for n in names))
            logger.info(
                "prepare_chat_mcp agent=%s: MCP already ready, matching_tools=%s",
                agent_id,
                matched,
            )
            return sorted(awaiting_auth)

        custom_missing = [n for n in missing_tools if n in custom_configs]
        builtin_missing = [n for n in missing_tools if n not in custom_configs]

        if custom_missing and uid is not None:
            for name in custom_missing:
                spec = custom_configs[name]
                if not isinstance(spec, dict) or not spec.get("transport"):
                    continue
                try:
                    tools = await self._get_or_load_mcp_tools(load_user.get(name, uid), name, spec)
                except Exception:
                    logger.exception(
                        "prepare_chat_mcp agent=%s: failed loading custom MCP %s",
                        agent_id,
                        name,
                    )
                    continue
                if tools:
                    try:
                        bound_user = load_user.get(name, uid)
                        _bind_custom_mcp_tools(
                            agent,
                            name,
                            tools,
                            user_id=bound_user if isinstance(bound_user, int) else None,
                        )
                    except Exception:
                        logger.exception(
                            "prepare_chat_mcp agent=%s: append_mcp_tools failed for %s",
                            agent_id,
                            name,
                        )
                        continue
                agent.config.mcp_server_configs[name] = dict(spec)

        gateway_missing: list[str] = []
        if builtin_missing and uid is not None:
            gateway_names = gateway_mcp_server_names(
                connector_repo=self._repos.connector_repo,
                user_id=uid,
            )
            gateway_missing = [n for n in builtin_missing if n in gateway_names]
            builtin_missing = [n for n in builtin_missing if n not in gateway_names]

        if gateway_missing and uid is not None:
            await self._attach_gateway_tools(
                agent,
                agent_id=agent_id,
                user_id=uid,
                server_names=gateway_missing,
            )

        if builtin_missing:
            now = time.monotonic()
            builtin_failures = self._get_builtin_mcp_failures()
            retry_builtin = [
                n
                for n in builtin_missing
                if uid is None
                or (uid, n) not in builtin_failures
                or builtin_failures[(uid, n)][0] <= now
            ]
            if not retry_builtin:
                logger.debug(
                    "prepare_chat_mcp agent=%s: skipping builtin MCP reload during cooldown (%s)",
                    agent_id,
                    builtin_missing,
                )
            else:
                logger.info(
                    "Reloading agent %s MCP tools (builtin_missing=%s)",
                    agent_id,
                    retry_builtin,
                )
                await self.reload_connectors(agent_id, connector_user_id=connector_user_id)
                agent = self.get_agent(agent_id)
                tool_set = getattr(agent, "_mcp_tool_name_set", frozenset())
                still_builtin = [
                    n
                    for n in retry_builtin
                    if n in agent.config.mcp_server_configs
                    and not any(t.startswith(f"{n}_") for t in tool_set)
                ]
                still_builtin.extend(
                    n for n in retry_builtin if n not in agent.config.mcp_server_configs
                )
                still_builtin = sorted(set(still_builtin))
                if uid is not None:
                    for n in retry_builtin:
                        if n not in still_builtin:
                            builtin_failures.pop((uid, n), None)
                if still_builtin:
                    import octop_harness.mcp as harness_mcp

                    from octop.infra.utils.env_file import (
                        env_file_path,
                        load_env_file,
                        overlay_stdio_mcp_configs,
                    )

                    subset = {
                        n: agent.config.mcp_server_configs[n]
                        for n in still_builtin
                        if isinstance(agent.config.mcp_server_configs.get(n), dict)
                        and agent.config.mcp_server_configs[n].get("transport")
                    }
                    if subset:
                        logger.info(
                            "prepare_chat_mcp agent=%s: targeted MCP reload for %s",
                            agent_id,
                            sorted(subset),
                        )
                        global_env = load_env_file(env_file_path(self._paths.root))
                        overlaid = overlay_stdio_mcp_configs(subset, global_env)
                        aload_diag = getattr(harness_mcp, "aload_mcp_tools_with_diagnostics", None)
                        if callable(aload_diag):
                            load_result = await aload_diag(overlaid)
                            extra = load_result.tools
                            failures = load_result.failures
                        else:
                            extra = await harness_mcp.aload_mcp_tools(overlaid)
                            failures = {}
                        if extra:
                            from octop.infra.agents.plugins.plugin_tool_names import (  # noqa: PLC0415
                                sanitize_plugin_tool_names,
                            )

                            sanitize_plugin_tool_names(extra)
                            agent.append_mcp_tools(extra)
                        if uid is not None:
                            cooldown_until = time.monotonic() + _BUILTIN_MCP_FAILURE_COOLDOWN_S
                            for failed_name, failure in failures.items():
                                builtin_failures[(uid, failed_name)] = (
                                    cooldown_until,
                                    failure.status_code,
                                    failure.message,
                                )
                            for loaded_name in subset:
                                if loaded_name not in failures:
                                    builtin_failures.pop((uid, loaded_name), None)

            # Full reload drops previously appended custom tools — re-inject from cache.
            if custom_configs and uid is not None:
                agent = self.get_agent(agent_id)
                tool_set = getattr(agent, "_mcp_tool_name_set", frozenset())
                for name in names:
                    if name not in custom_configs:
                        continue
                    if any(t.startswith(f"{name}_") for t in tool_set):
                        continue
                    spec = custom_configs[name]
                    if not isinstance(spec, dict) or not spec.get("transport"):
                        continue
                    try:
                        tools = await self._get_or_load_mcp_tools(
                            load_user.get(name, uid), name, spec
                        )
                    except Exception:
                        logger.exception(
                            "prepare_chat_mcp agent=%s: re-inject custom MCP %s failed",
                            agent_id,
                            name,
                        )
                        continue
                    if tools:
                        bound_user = load_user.get(name, uid)
                        _bind_custom_mcp_tools(
                            agent,
                            name,
                            tools,
                            user_id=bound_user if isinstance(bound_user, int) else None,
                        )
                        agent.config.mcp_server_configs[name] = dict(spec)
                    tool_set = getattr(agent, "_mcp_tool_name_set", frozenset())

        agent = self.get_agent(agent_id)
        tool_set = getattr(agent, "_mcp_tool_name_set", frozenset())
        still_missing = sorted(n for n in names if not any(t.startswith(f"{n}_") for t in tool_set))
        if still_missing:
            logger.warning(
                "prepare_chat_mcp agent=%s: tools still missing for %s",
                agent_id,
                still_missing,
            )
        if aliases:
            short_to_long = {short: long for long, short in aliases.items()}
            still_missing = [
                short_to_long[name]
                if name in short_to_long and short_to_long[name] in requested
                else name
                for name in still_missing
            ]
        if awaiting_auth:
            missing = list(still_missing)
            for name in sorted(awaiting_auth):
                if name not in missing:
                    missing.append(name)
            still_missing = missing
        return still_missing
    async def _post_start_agent(
        self,
        row: AgentRow,
        agent: HarnessAgent,
        cfg: HarnessAgentConfig,
        *,
        user_display: str = "User",
    ) -> None:
        from octop.infra.agents.teams import is_team_agent  # noqa: PLC0415

        team_host = is_team_agent(row)
        uid = self._connector_uid_for(row)
        if uid is not None and not team_host:
            inject_missing_gateway_tools(
                agent,
                svc=self._connector_svc,
                connector_repo=self._repos.connector_repo,
                user_id=uid,
                agent_id=row.agent_id,
                mcp_server_configs=cfg.mcp_server_configs,
            )
        if not team_host:
            _sanitize_bound_mcp_tools(agent)
        if team_host:
            self.strip_team_host_runtime_tools(row.agent_id)
        tool_set: frozenset[str] = getattr(agent, "_mcp_tool_name_set", frozenset())
        logger.info(
            "Agent %s started with mcp_servers=%s mcp_tool_count=%d tools_sample=%s",
            row.agent_id,
            sorted(agent.config.mcp_server_configs.keys()),
            len(tool_set),
            sorted(tool_set)[:8],
        )
        if not team_host and getattr(row, "kind", None) != "managed":
            ws = agent.workspace
            try:
                from octop.infra.agents.builtin_skills import (  # noqa: PLC0415
                    sync_octop_builtin_skills,
                )

                synced_skills = await sync_octop_builtin_skills(ws)
                logger.info(
                    "Agent %s: synced Octop built-in skills=%s",
                    row.agent_id,
                    synced_skills,
                )
            except Exception:
                logger.warning(
                    "Agent %s: failed to sync Octop built-in skills",
                    row.agent_id,
                    exc_info=True,
                )
            if getattr(row, "template_name", None) == "general-assistant":
                try:
                    from octop.infra.agents.experts.supplements import (  # noqa: PLC0415
                        install_supplements,
                    )

                    await install_supplements(ws)
                except Exception:
                    logger.warning(
                        "Agent %s: failed to sync supplement skills",
                        row.agent_id,
                        exc_info=True,
                    )
            if self._plugin_manager is not None:
                agent_plugins = self.get_config(row.agent_id).get("plugins")
                await asyncio.to_thread(
                    self._plugin_manager.sync_skills_to_workspace,
                    ws,
                    agent_plugins=agent_plugins,
                )

        # Patch config when bootstrap finishes, but defer graph recompile until
        # the in-flight turn has fully drained (sync _init_graph mid-stream segfaults).
        if not team_host and not agent.is_bootstrapped():
            agent_id = row.agent_id

            def _on_bootstrap_complete() -> None:
                self._bootstrap_known[agent_id] = True
                self._mark_bootstrap_graph_refresh_pending(agent_id, agent)

            agent.on_bootstrap_complete = _on_bootstrap_complete
        await self._notify_agent_started(row.agent_id)
    def _agent_runtime_bundle(
        self, row: AgentRow
    ) -> tuple[HarnessAgentConfig, dict[str, Any], list[str], str]:
        from octop.infra.utils.browser_media import (  # noqa: PLC0415
            agent_outbound_screenshots_dir,
            configure_browser_profiles_dir,
            configure_browser_screenshots_dir,
            octop_browser_profiles_dir,
        )

        configure_browser_screenshots_dir(
            agent_outbound_screenshots_dir(self.resolve_workspace_dir(row.agent_id)),
        )
        # Shared across agents — not under a single agent workspace.
        configure_browser_profiles_dir(octop_browser_profiles_dir(self._paths))
        user_display = "User"
        if row.user_id is not None:
            owner = self._repos.user_repo.get(row.user_id)
            if owner is not None:
                user_display = owner.display_name or owner.username or user_display
        cfg = self._build_harness_config(row)
        metadata: dict[str, Any] = {
            "user_id": row.user_id,
            "description": row.description,
            "display_name": row.name,
            "icon": row.icon,
            "template_name": row.template_name,
        }
        self._apply_peer_profile_metadata(metadata, row.agent_id, row.description)
        tags: list[str] = []
        if getattr(row, "kind", None) == "team":
            tags.append("team")
        if row.template_name:
            tags.append(row.template_name)
        return cfg, metadata, tags, user_display
    def _managed_harness_config(
        self,
        row: AgentRow,
        *,
        cfg: dict[str, Any],
        harness_workspace: Path,
        backend: Any,
    ) -> HarnessAgentConfig:
        """Harness config for an ACP-backed agent.

        Chat, workspace files, skills, and subagents still go through the
        same surfaces as an expert. Bootstrap and the model tool stack stay
        off: the connected runner executes the turn. Memory follows this
        expert's stored config and stays off unless that config enables it.
        """
        from octop.infra.agents.managed import (  # noqa: PLC0415
            managed_skill_dir,
            managed_subagent_dir,
        )
        from octop.infra.agents.workspace.dir import (  # noqa: PLC0415
            system_files_path_from_config,
        )

        acp_user_id = row.user_id
        if acp_user_id is None:
            acp_user_id = self._connector_user_override.get(row.agent_id)
        runners = self._acp_settings.load_runners(acp_user_id) if acp_user_id is not None else {}
        acp_config = runtime_acp_config(runners)
        runner = cfg.get("managed_runner")
        runner_id = runner.strip() if isinstance(runner, str) else ""
        memory_settings = _memory_extract_settings(
            cfg,
            is_ref_usable=self._providers.is_model_ref_usable,
            reasoning_for_ref=self._providers.get_model_reasoning_capability,
            global_defaults=self.get_global_memory_defaults(),
        )
        if memory_settings.get("memory_enabled") is not True:
            memory_settings = {
                key: False
                for key in (
                    "memory_enabled",
                    "memory_capture_enabled",
                    "memory_recall_inject_enabled",
                    "memory_extract_on_session_end",
                )
                if key in _HARNESS_AGENT_CONFIG_FIELDS
            }
        built = HarnessAgentConfig(
            name=self._runtime_memory_namespace(row.agent_id),
            workspace_dir=harness_workspace,
            system_files_path=system_files_path_from_config(cfg),
            language=resolve_user_locale(
                user_repo=self._repos.user_repo,
                user_id=row.user_id or 0,
            ),
            backend=backend,
            bootstrap_enabled=False,
            acp_runners=acp_config.runners,
            acp_delegate_enabled=False,
            default_timezone=self._config.default_timezone,
            **memory_settings,
        )
        if runner_id and "managed_runner" in _HARNESS_AGENT_CONFIG_FIELDS:
            built.managed_runner = runner_id
            from octop.infra.agents.managed import link_managed_skill_packages  # noqa: PLC0415

            package_dirs = self._resolve_skill_package_dirs(row.agent_id)
            link_managed_skill_packages(
                harness_workspace,
                runner_id,
                [Path(item) for item in package_dirs],
            )
            built.skills_dir = [managed_skill_dir(runner_id), *package_dirs]
            if "subagents_path" in _HARNESS_AGENT_CONFIG_FIELDS:
                built.subagents_path = managed_subagent_dir(runner_id)
        return built
    def _build_harness_config(self, row: AgentRow) -> HarnessAgentConfig:
        """Convert an AgentRow into a HarnessAgentConfig."""
        from octop_harness.middleware.bootstrap import bootstrap_marker_exists  # noqa: PLC0415

        from octop.infra.agents.workspace.dir import (  # noqa: PLC0415
            harness_workspace_path,
            resolve_workspace_host_path,
            system_files_path_from_config,
        )

        cfg = self._agent_config_dict(row)
        raw = cfg.get("workspace_dir")
        stored = self._repos.agent_repo.get(row.agent_id) is not None
        if isinstance(raw, str) and raw.strip() and stored:
            # Host mkdir may remap an unwritable leftover (e.g. /root/.octop/…)
            # and persist the new path; re-read so harness gets that string.
            workspace_dir = self.resolve_workspace_dir(row.agent_id)
            persisted = self.get_config(row.agent_id)
            if persisted:
                cfg = persisted
            raw = cfg.get("workspace_dir")
            if isinstance(raw, str) and raw.strip():
                harness_workspace = harness_workspace_path(raw, cfg)
            else:
                harness_workspace = workspace_dir
        elif isinstance(raw, str) and raw.strip():
            # Unit tests pass an in-memory row that is not in the repo.
            harness_workspace = harness_workspace_path(raw, cfg)
            workspace_dir = resolve_workspace_host_path(raw, cfg)
            workspace_dir.mkdir(parents=True, exist_ok=True)
        else:
            # Legacy / incomplete row: backfill classic host workspace (also
            # lifts profile keys such as skill_package_ids into columns).
            workspace_dir = self.resolve_workspace_dir(row.agent_id)
            harness_workspace = workspace_dir
            persisted = self.get_config(row.agent_id)
            if persisted:
                cfg = persisted

        backend = self._prepare_e2b_compat_backend(
            self._prepare_cube_backend(
                self._backend_spec_for_row(row, cfg=cfg, workspace_dir=workspace_dir), row
            ),
            row,
        )
        if getattr(row, "kind", None) == "managed":
            # The ACP runner is the agent. Reuse the workspace and runner
            # binding; do not assemble the expert tool or bootstrap stack.
            # Memory starts only when this expert's config enables it.
            return self._managed_harness_config(
                row,
                cfg=cfg,
                harness_workspace=harness_workspace,
                backend=backend,
            )
        ws = self._backend_workspace_for_row(
            row,
            cfg=cfg,
            workspace_dir=workspace_dir,
            allow_ephemeral_remote=(
                self._spec_is_opensandbox(backend) or self._spec_is_ephemeral_e2b_compat(backend)
            ),
        )

        from octop.infra.agents.teams import is_team_agent  # noqa: PLC0415

        team_host = is_team_agent(row)

        cron_tools: list[Any] | None = None
        if not team_host and self._cron_manager is not None:
            from octop.infra.cron.tools import build_cronjob_tools  # noqa: PLC0415

            cron_tools = build_cronjob_tools(self._cron_manager)

        from octop.infra.knowledge.tools import (  # noqa: PLC0415
            KnowledgeToolServices,
            build_knowledge_tools,
        )

        knowledge_tools: list[Any] = []
        if not team_host:
            knowledge_tools = build_knowledge_tools(KnowledgeToolServices(self))

        api_tools: list[Any] = []
        if not team_host:
            from octop.infra.agents.octop_api import build_octop_api_tool  # noqa: PLC0415

            api_tools = [build_octop_api_tool(self._repos)]

        mobile_tools: list[Any] = []
        if not team_host and self._config.capabilities.mobile.enabled:
            from octop.infra.control.mobile.tools import build_mobile_tools  # noqa: PLC0415

            def _mobile_workspace_for(agent_id: str) -> Any:
                # Prefer the running agent's workspace — authoritative for
                # docker / ephemeral remote sandboxes; ws is the start-time
                # fallback for the agent being configured here.
                if self._harness_manager is not None:
                    with suppress(Exception):
                        return self._harness_manager.get_agent(agent_id).agent.workspace
                return ws if agent_id == row.agent_id else None

            mobile_tools = build_mobile_tools(
                self._config,
                user_repo=self._repos.user_repo,
                workspace_for=_mobile_workspace_for,
            )

        from octop_harness.plugins import PluginRegistry, build_plugin_tools  # noqa: PLC0415

        from octop.infra.agents.plugins.plugin_tool_defaults import (  # noqa: PLC0415
            agent_plugin_enabled,
            expand_plugin_tools_default_on,
        )

        global_plugins = (
            self._plugin_manager.global_enabled_map() if self._plugin_manager is not None else {}
        )
        registered = [(reg.plugin_id, reg.name) for reg in PluginRegistry().all_tools()]
        agent_plugins = cfg.get("plugins")
        agent_plugins_map = agent_plugins if isinstance(agent_plugins, dict) else {}
        effective_plugins = dict(global_plugins)
        plugin_tools: list[Any] = []
        if not team_host:
            for plugin in PluginRegistry().list_plugins():
                if not agent_plugin_enabled(agent_plugins_map, plugin.manifest.id):
                    effective_plugins[plugin.manifest.id] = False
            mount_plugins = expand_plugin_tools_default_on(
                agent_plugins_map,
                registered_tools=registered,
                global_plugins=effective_plugins,
            )
            plugin_tools = build_plugin_tools(
                agent_plugins=mount_plugins,
                global_plugins=effective_plugins,
            )
        else:
            for plugin in PluginRegistry().list_plugins():
                effective_plugins[plugin.manifest.id] = False
        # Plugin authors may register tools with non-ASCII (e.g. Chinese) names,
        # which strict LLM tool-name APIs reject. Rewrite them to legal names
        # before binding, keeping the original in the description. Config keys
        # and the plugin-side closures still use the original names.
        from octop.infra.agents.plugins.plugin_tool_names import (  # noqa: PLC0415
            extract_original_plugin_label,
            sanitize_plugin_tool_names,
        )

        sanitize_plugin_tool_names(
            plugin_tools,
            reserved={
                str(getattr(t, "name", ""))
                for t in [*(cron_tools or []), *knowledge_tools, *api_tools, *mobile_tools]
            },
        )
        self._plugin_tool_labels[row.agent_id] = {
            str(getattr(tool, "name", "")): label
            for tool in plugin_tools
            if (label := extract_original_plugin_label(str(getattr(tool, "description", "") or "")))
        }
        plugin_middleware = PluginRegistry().build_middleware_chain(
            global_enabled=effective_plugins
        )
        global_policy = self._security.harness_policy()
        agent_override = cfg.get("security") if isinstance(cfg.get("security"), dict) else None
        policy = SecurityPolicy.merge(global_policy, agent_override)

        from octop.infra.agents.middleware.binary_read_guard import BinaryReadGuardMiddleware
        from octop.infra.agents.middleware.browser_profile import BrowserProfileMiddleware
        from octop.infra.agents.middleware.host_dispatch_guard import HostDispatchGuardMiddleware
        from octop.infra.agents.middleware.mcp_output_schema import (
            McpOutputSchemaMiddleware,
            harness_handles_mcp_tool_errors,
        )
        from octop.infra.agents.middleware.octop_ui_offload import OctopUiOffloadMiddleware
        from octop.infra.agents.middleware.reasoning import ReasoningRequestMiddleware
        from octop.infra.agents.middleware.shared_asset_guard import (
            SharedAgentAssetGuardMiddleware,
        )
        from octop.infra.agents.middleware.team_dispatch import TeamDispatchBriefingMiddleware
        from octop.infra.agents.middleware.team_file_target import TeamFileTargetMiddleware
        from octop.infra.agents.middleware.thread_artifacts import ThreadArtifactsMiddleware
        from octop.infra.agents.middleware.token_quota import TokenQuotaMiddleware
        from octop.infra.agents.middleware.workspace_image import (
            WorkspaceImageMaterializeMiddleware,
        )
        from octop.infra.knowledge.hint import KnowledgeSearchHintMiddleware

        # FilesystemGuard + ModelSettings live in octop-harness (auto-mounted).
        # BinaryReadGuard stays Octop-specific (inbound/attachment product policy).
        # ThreadArtifacts writes workspace paths onto threads after successful tools.
        # WorkspaceImageMaterialize expands path-only vision refs at model-call time.
        # OctopUiOffload stays innermost so every outer middleware observes the
        # slimmed content consistently; it only touches octop_ui plugin envelopes,
        # disjoint from the file-tool results ThreadArtifacts cares about.
        uid = getattr(row, "user_id", None)
        agent_locale = (
            resolve_user_locale(user_repo=self._repos.user_repo, user_id=uid)
            if isinstance(uid, int) and uid > 0
            else DEFAULT_LOCALE
        )
        agent_middleware: list[Any] = [
            *plugin_middleware,
            TokenQuotaMiddleware(
                policy_repo=self._repos.user_policy_repo,
                usage_repo=self._repos.usage_repo,
            ),
            ReasoningRequestMiddleware(),
            TeamDispatchBriefingMiddleware(),
            TeamFileTargetMiddleware(agent_id=row.agent_id, lookup=self.get_agent),
            KnowledgeSearchHintMiddleware(),
            BrowserProfileMiddleware(),
            BinaryReadGuardMiddleware(),
            SharedAgentAssetGuardMiddleware(
                owner_user_id=uid if isinstance(uid, int) else None,
                user_repo=self._repos.user_repo,
                workspace=ws,
            ),
            *(() if harness_handles_mcp_tool_errors() else (McpOutputSchemaMiddleware(),)),
            WorkspaceImageMaterializeMiddleware(workspace=ws, locale=agent_locale),
            ThreadArtifactsMiddleware(
                thread_repo=self._repos.thread_repo,
                workspace_dir=harness_workspace,
                agent_id=row.agent_id,
            ),
            OctopUiOffloadMiddleware(),
        ]
        if team_host:
            agent_middleware.append(HostDispatchGuardMiddleware(locale=agent_locale))

        merged_tools: list[Any] = []
        if cron_tools:
            merged_tools.extend(cron_tools)
        merged_tools.extend(knowledge_tools)
        merged_tools.extend(api_tools)
        merged_tools.extend(mobile_tools)
        merged_tools.extend(plugin_tools)
        merged_tools.extend(
            shared_memory_tools(row, self._repos.secret_repo, self._repos.agent_repo.get)
        )
        # agent_list / ask_agent: PeerAgentMiddleware (team_enabled=True), not config.tools.

        acp_section = cfg.get("acp")
        acp_raw: dict[str, Any] = acp_section if isinstance(acp_section, dict) else {}
        from octop_harness.acp.models import ACPConfig

        if team_host:
            acp_raw = {}
            acp_config = ACPConfig.from_dict({"runners": {}})
        else:
            acp_user_id = row.user_id
            if acp_user_id is None:
                acp_user_id = self._connector_user_override.get(row.agent_id)
            runners_dict = (
                self._acp_settings.load_runners(acp_user_id) if acp_user_id is not None else {}
            )
            acp_config = runtime_acp_config(runners_dict)

        system_prompt = row.system_prompt
        memory: tuple[str, ...] | None = None
        if not team_host and not bootstrap_marker_exists(ws):
            system_prompt = None
            memory = ()

        mcp_server_configs: dict[str, Any] = {}
        if not team_host:
            uid = self._connector_uid_for(row)
            if uid is not None:
                mcp_server_configs = build_mcp_server_configs_for_user(
                    svc=self._connector_svc,
                    connector_repo=self._repos.connector_repo,
                    user_id=uid,
                    agent_id=row.agent_id,
                    agent_user_id=row.user_id,
                    config=self._config,
                )
            elif row.user_id is None:
                logger.warning(
                    "_build_harness_config agent=%s agent.user_id=NULL and no "
                    "connector_user_override — mcp_server_configs will be empty "
                    "(shared agent needs chat user id)",
                    row.agent_id,
                )

            from octop.infra.utils.env_file import (  # noqa: PLC0415
                env_file_path,
                load_env_file,
                overlay_stdio_mcp_configs,
            )

            mcp_server_configs = overlay_stdio_mcp_configs(
                mcp_server_configs,
                load_env_file(env_file_path(self._paths.root)),
            )

        skill_dirs: list[str] = []
        plugin_skills_disabled: set[str] = set()
        if not team_host:
            configured_skill_dirs = self._normalize_skills_dir_config(cfg.get("skills"))
            package_skill_dirs = (
                self._resolve_skill_package_dirs(row.agent_id)
                if self._backend_supports_host_skill_packages(
                    backend,
                    workspace_dir=workspace_dir,
                )
                else []
            )
            skill_dirs = configured_skill_dirs + package_skill_dirs
            if self._plugin_manager is not None:
                for plugin_item in self._plugin_manager.list_installed():
                    plugin_id = str(plugin_item.get("id") or "")
                    if plugin_id and (
                        plugin_item.get("enabled", True) is False
                        or not agent_plugin_enabled(agent_plugins_map, plugin_id)
                    ):
                        plugin_skills_disabled.update(
                            self._plugin_manager.plugin_skill_names(plugin_id)
                        )

        from octop.infra.agents.workspace.execute_env import (
            inject_agent_execute_env,  # noqa: PLC0415
        )

        backend = inject_agent_execute_env(
            self._prepare_docker_backend(backend, row),
            paths=self._paths,
            row=row,
            workspace_dir=workspace_dir,
            cfg=cfg,
        )
        # OpenSandbox.create is not idempotent — reuse the instance already
        # wrapped by ``ws`` so start does not spawn a second remote sandbox.
        # The same reuse applies when the workspace wrap adapted an older
        # read/ls surface (S3 / Postgres / COS / …) to ReadResult/LsResult.
        from octop.infra.backend.compat import (  # noqa: PLC0415
            is_adapted_backend,
            is_remote_backend_spec,
        )

        harness_backend: Any = (
            ws.backend
            if (
                self._spec_is_opensandbox(backend)
                or self._spec_is_cubesandbox(backend)
                or self._spec_is_e2b_compat(backend)
                or is_adapted_backend(ws.backend)
                or is_remote_backend_spec(backend)
            )
            else backend
        )

        harness_fields: dict[str, Any] = {}
        if "decision" in _HARNESS_AGENT_CONFIG_FIELDS:
            harness_fields["decision"] = self._decision.harness_config()
        if "on_aux_usage" in _HARNESS_AGENT_CONFIG_FIELDS:
            harness_fields["on_aux_usage"] = self._make_aux_usage_callback(row)

        harness_cfg = HarnessAgentConfig(
            name=self._runtime_memory_namespace(row.agent_id),
            workspace_dir=harness_workspace,
            system_files_path=system_files_path_from_config(cfg),
            # Owner's stored locale only. Per-message language would change
            # the cached system prefix on every switch.
            language=resolve_user_locale(
                user_repo=self._repos.user_repo,
                user_id=row.user_id or 0,
            ),
            # Memory aux LLM (extraction / promotion) needs a concrete ref; fall
            # back to the same resolution AUTO chat routing uses (active model
            # first, else first usable) — so promotion works whenever chat does.
            # Per-turn AUTO routing is unaffected: the gateway resolves models via
            # ``resolve_explicit_default_model`` directly.
            default_model=(
                self._providers.resolve_explicit_default_model(row, cfg)
                or self._resolve_configured_fallback_model_ref()
            ),
            system_prompt=system_prompt,
            memory=memory,
            backend=harness_backend,  # spec, or live OpenSandbox instance
            mcp_server_configs=mcp_server_configs,
            tools=merged_tools or None,
            middleware=agent_middleware or None,
            bootstrap_enabled=not team_host,
            acp_runners=acp_config.runners,
            acp_delegate_enabled=bool(acp_raw.get("tool_enabled", False)),
            skills_disabled=frozenset(skills_disabled_set(cfg) | plugin_skills_disabled),
            skills_dir=skill_dirs or None,
            default_timezone=self._config.default_timezone,
            media_generation=self._media_generation.harness_config(),
            **harness_fields,
            **_memory_extract_settings(
                cfg,
                is_ref_usable=self._providers.is_model_ref_usable,
                reasoning_for_ref=self._providers.get_model_reasoning_capability,
                global_defaults=self.get_global_memory_defaults(),
            ),
            **_resolve_memory_backend_kwargs(cfg, workspace_dir=workspace_dir, config=self._config),
            **harness_summarization_kwargs(cfg, supported_fields=_HARNESS_AGENT_CONFIG_FIELDS),
        )
        if "tools_disabled" in _HARNESS_AGENT_CONFIG_FIELDS:
            from octop.infra.agents.settings.tool_catalog import effective_tools_disabled
            from octop.infra.agents.teams import host_tools_disabled

            disabled = effective_tools_disabled(
                cfg,
                registered_plugin_tools=registered,
                global_plugins=global_plugins,
            )
            if team_host:
                disabled = set(host_tools_disabled(disabled))
            harness_cfg.tools_disabled = frozenset(disabled)
        applied = policy.apply_to_config(harness_cfg)
        applied = self._apply_team_host_config(applied, row)
        applied = self._merge_agently_write_interrupts(
            applied, self._connector_uid_for(row) if not team_host else None
        )
        if api_tools:
            from octop.infra.agents.octop_api import write_interrupt_on  # noqa: PLC0415

            applied = replace(
                applied, interrupt_on={**(applied.interrupt_on or {}), **write_interrupt_on()}
            )
        interrupt_on = apply_session_bypass(applied.interrupt_on, self._hitl_session_store)
        if interrupt_on is not applied.interrupt_on:
            applied = replace(applied, interrupt_on=interrupt_on)
        model_retry = resolve_model_retry(cfg)
        prefix: list[Any] = call_guard_middleware(cfg)
        if model_retry.enabled and applied.model_retry_enabled:
            factory = (
                self._harness_manager.shared_factory if self._harness_manager is not None else None
            )
            get_chat_model = getattr(factory, "get_chat_model", None)
            if callable(get_chat_model):
                from octop.infra.agents.middleware.model_failover import (
                    SafeModelFailoverMiddleware,
                )

                prefix.append(
                    SafeModelFailoverMiddleware(
                        health=self._model_health,
                        candidates=lambda _current_ref, needs_multimodal: (
                            self._auto_route_candidates(needs_multimodal=needs_multimodal)
                        ),
                        model_for_ref=get_chat_model,
                        max_retries=model_retry.max_retries,
                        initial_delay=model_retry.initial_delay,
                        max_delay=model_retry.max_delay,
                        on_failure="error",
                    )
                )
            else:
                from langchain.agents.middleware import ModelRetryMiddleware

                prefix.append(
                    ModelRetryMiddleware(
                        max_retries=model_retry.max_retries,
                        initial_delay=model_retry.initial_delay,
                        max_delay=model_retry.max_delay,
                        on_failure="error",
                    )
                )
        # The host owns model retry, so harness must not mount a second copy.
        applied = replace(
            applied,
            model_retry_enabled=False,
            middleware=[*prefix, *(applied.middleware or [])],
        )
        self._tool_guard_rules.ensure_seeded()
        final_cfg = replace(
            applied,
            tool_guard_rules_dir=str(self._tool_guard_rules.rules_dir),
        )
        factory = (
            self._harness_manager.shared_factory if self._harness_manager is not None else None
        )
        get_chat_model = getattr(factory, "get_chat_model", None)
        if callable(get_chat_model):
            from octop.infra.agents.middleware.subagent_model_access import (  # noqa: PLC0415
                SubagentModelGuard,
            )

            final_cfg._octop_subagent_model_guard = SubagentModelGuard(  # type: ignore[attr-defined]
                model_allowed=self.model_ref_allowed_for_user,
                is_model_usable=self._providers.is_model_ref_usable,
                resolve_fallback=lambda uid: self.resolve_fallback_model_ref(user_id=uid),
                get_chat_model=get_chat_model,
            )
        return final_cfg
    def _merge_agently_write_interrupts(
        self, cfg: HarnessAgentConfig, user_id: int | None
    ) -> HarnessAgentConfig:
        extra = self._agently_write_interrupts(user_id)
        if not extra:
            return cfg
        return replace(cfg, interrupt_on={**(cfg.interrupt_on or {}), **extra})
    def _apply_team_host_config(self, cfg: HarnessAgentConfig, row: Any) -> HarnessAgentConfig:
        from octop.infra.agents.teams import host_system_prompt, host_tools_disabled, is_team_agent

        if not is_team_agent(row):
            if "peer_invoke_mode" in _HARNESS_AGENT_CONFIG_FIELDS:
                return replace(cfg, peer_invoke_mode="sync")
            return cfg
        updates: dict[str, Any] = {}
        if "tools_disabled" in _HARNESS_AGENT_CONFIG_FIELDS:
            updates["tools_disabled"] = host_tools_disabled(
                frozenset(getattr(cfg, "tools_disabled", ()) or ())
            )
        if "team_peers" in _HARNESS_AGENT_CONFIG_FIELDS:
            updates["team_peers"] = tuple(self._teams.member_ids(row.agent_id))
        if "peer_invoke_mode" in _HARNESS_AGENT_CONFIG_FIELDS:
            updates["peer_invoke_mode"] = "async"
        if "mcp_server_configs" in _HARNESS_AGENT_CONFIG_FIELDS:
            updates["mcp_server_configs"] = {}
        if "skills_dir" in _HARNESS_AGENT_CONFIG_FIELDS:
            updates["skills_dir"] = None
        if "tools" in _HARNESS_AGENT_CONFIG_FIELDS:
            updates["tools"] = None
        if "subagents_auto_load" in _HARNESS_AGENT_CONFIG_FIELDS:
            updates["subagents_auto_load"] = False
        if "bootstrap_enabled" in _HARNESS_AGENT_CONFIG_FIELDS:
            updates["bootstrap_enabled"] = False
        if "todos_enabled" in _HARNESS_AGENT_CONFIG_FIELDS:
            updates["todos_enabled"] = False
        if "system_prompt" in _HARNESS_AGENT_CONFIG_FIELDS:
            updates["system_prompt"] = host_system_prompt(row, self._repos.user_repo)
        return replace(cfg, **updates) if updates else cfg
