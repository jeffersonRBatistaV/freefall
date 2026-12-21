"""Reasoning effort per model: the `@level` variant (providers/effort.py)."""

import pytest

from freefall.config import Config
from freefall.providers import Frame, Message, get_provider
from freefall.providers.effort import split_effort
from freefall.providers.gemini import build_payload as gemini_payload

MSGS = [Message("system", "s"), Message("user", "u")]


@pytest.mark.parametrize(
    "model, want",
    [
        ("deepseek-flash@high", ("deepseek-flash", "high")),
        ("deepseek-flash", ("deepseek-flash", "")),
        ("claude-x@20240620", ("claude-x@20240620", "")),  # not a level: part of the id
        ("m@OFF", ("m", "off")),
    ],
)
def test_split(model, want):
    assert split_effort(model) == want


def test_deepseek_thinks_only_when_asked():
    cfg = Config()
    fast = get_provider("deepseek:deepseek-flash", cfg).payload(MSGS, [], 800)
    deep = get_provider("deepseek:deepseek-flash@medium", cfg).payload(MSGS, [], 800)
    assert fast["thinking"] == {"type": "disabled"} and "reasoning_effort" not in fast
    assert deep["thinking"] == {"type": "enabled"} and deep["reasoning_effort"] == "medium"
    assert deep["max_tokens"] > fast["max_tokens"]
    assert deep["model"] == "deepseek-flash"


def test_openrouter_effort_replaces_reasoning_off():
    p = get_provider("openrouter:a/b@high", Config()).payload(MSGS, [], 800)
    assert p["reasoning"] == {"effort": "high", "exclude": True} and "reasoning_effort" not in p


def test_openai_compatible_sends_reasoning_effort():
    p = get_provider("lmstudio:qwen@off", Config()).payload(MSGS, [], 800)
    assert p["reasoning_effort"] == "none"


def test_gemini_levels():
    g3 = get_provider("gemini:gemini-3.1-flash-lite@high", Config())
    g2 = get_provider("gemini:gemini-2.5-flash@low", Config())
    assert g3.thinking == {"thinkingLevel": "high"}
    assert g2.thinking == {"thinkingBudget": 1024}
    assert gemini_payload(MSGS, [], 800, g3.thinking)["generationConfig"]["thinkingConfig"] == g3.thinking
