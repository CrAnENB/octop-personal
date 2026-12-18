"""Regressions for AgentManager mixin split edge cases."""

from __future__ import annotations

from unittest.mock import MagicMock

import pytest

from octop.infra.agents.manager_backends import BackendsMixin
from octop.infra.agents.manager_settings import SettingsMixin
from octop.infra.errors import ErrorCode, OctopError


class _SettingsHarness(SettingsMixin):  # type: ignore[misc]
    """Minimal host that exposes only what sync_skills_disabled needs."""

    def __init__(self, agent: object) -> None:
        self._agent = agent

    def get_agent(self, agent_id: str) -> object:  # noqa: ARG002
        if isinstance(self._agent, Exception):
            raise self._agent
        return self._agent


def test_composite_e2b_compat_check_does_not_raise_name_error() -> None:
    """Recursion must reference BackendsMixin, not the removed AgentManager name."""
    spec = {
        "type": "composite",
        "default": "e2b",
        "routes": {"vision": {"type": "e2b_compat"}},
    }
    assert BackendsMixin._spec_is_e2b_compat(spec) is True
    assert BackendsMixin._spec_is_e2b_compat({"type": "composite", "default": "e2b"}) is False


def test_sync_skills_disabled_noops_when_agent_not_loaded() -> None:
    host = _SettingsHarness(OctopError(ErrorCode.AGENT_NOT_FOUND, "not loaded"))
    host.sync_skills_disabled("agent1", {"skill_a"})  # must not raise


def test_sync_skills_disabled_pushes_to_loaded_agent() -> None:
    agent = MagicMock()
    host = _SettingsHarness(agent)
    disabled = {"skill_a", "skill_b"}
    host.sync_skills_disabled("agent1", disabled)
    agent.set_skills_disabled.assert_called_once_with(disabled)


def test_sync_skills_disabled_tolerates_agent_without_setter() -> None:
    host = _SettingsHarness(object())
    host.sync_skills_disabled("agent1", {"skill_a"})  # must not raise
