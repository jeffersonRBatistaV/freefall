"""The app's model picker: each listed model's roles (vendor_models.py)."""

import pytest

from freefall import vendor_models as vm


@pytest.mark.parametrize(
    "vendor, model_id, planner, decider, stt",
    [
        ("deepseek", "deepseek-flash", True, True, False),
        ("deepseek", "deepseek-v4-pro", False, True, False),  # text only: cannot plan from the screen
        ("openai", "gpt-4o-mini-transcribe", False, False, True),
        ("openai", "text-embedding-3-large", None, None, None),  # not listed at all
        ("openai", "gpt-6-luna", True, True, False),
        ("gemini", "gemini-3.1-flash-lite", True, True, True),  # Gemini transcribes with Flash
        ("anthropic", "claude-haiku-5-5", True, True, False),
    ],
)
def test_roles(vendor, model_id, planner, decider, stt):
    m = vm.classify(vendor, model_id, vision=True if vendor in ("anthropic", "gemini") else None)
    if planner is None:
        assert m is None
        return
    assert (m.planner, m.decider, m.stt) == (planner, decider, stt)


def test_unknown_vision_is_kept_for_the_brain_but_marked():
    m = vm.classify("ollama", "some-local-model")
    assert m.vision is None and m.planner


def test_deepseek_lists_its_speech_model(monkeypatch):
    monkeypatch.setenv("DEEPSEEK_API_KEY", "k")
    monkeypatch.setattr(vm, "_get", lambda url, headers: {"data": [{"id": "deepseek-flash"}]})
    from freefall.config import Config

    ids = [m.id for m in vm.list_models("deepseek", Config())]
    assert ids == ["asr", "deepseek-flash"]


def test_a_refused_key_says_so(monkeypatch):
    def refused(url, headers):
        raise vm.ModelListError("the key was refused: check it and save it again")

    monkeypatch.setenv("OPENAI_API_KEY", "k")
    monkeypatch.setattr(vm, "_get", refused)
    from freefall.config import Config

    with pytest.raises(vm.ModelListError, match="refused"):
        vm.list_models("openai", Config())
