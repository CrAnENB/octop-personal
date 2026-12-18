"""Shared module-level helpers and constants for AgentManager mixins.

Kept here so mixins can import them without a circular import back to
octop.infra.agents.manager. The facade keeps its own copies so that
test patches on the facade's module namespace still take effect.
"""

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



__all__ = [
    "AgentCreateSpec",
    "_AGENT_BOOT_START_TIMEOUT",
    "_AGENT_STATES_NEEDING_MODEL_RELOAD",
    "_BUILTIN_MCP_FAILURE_COOLDOWN_S",
    "_CUSTOM_AGENT_ID_RE",
    "_HARNESS_AGENT_CONFIG_FIELDS",
    "_PROVIDER_RELOAD_CONCURRENCY",
    "_RESERVED_AGENT_IDS",
    "_bind_custom_mcp_tools",
    "_fill_missing_subagent_colors",
    "_memory_aux_model_settings",
    "_memory_extract_settings",
    "_model_retry_on_failure",
    "_reject_shared_memory_namespace",
    "_resolve_memory_backend_kwargs",
    "_sanitize_bound_mcp_tools",
    "_stored_id_list",
    "_supports_memory_extract_rules",
    "memory_extract_supported_options",
    "skill_package_ids_list",
    "skills_disabled_set",
    "tools_disabled_set",
    "validate_custom_agent_id",
]
