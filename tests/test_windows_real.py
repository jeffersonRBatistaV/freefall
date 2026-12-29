"""What tests/windows_cases/real.py decides by itself, with no model and no app."""

from pathlib import Path

import pytest

CASES = Path(__file__).parent / "windows_cases"


def test_real_tasks_have_a_kind_and_known_services(monkeypatch):
    monkeypatch.syspath_prepend(str(CASES))
    import real

    assert {n for names in real.KINDS.values() for n in names} == set(real.TASKS)
    assert real.services("openrouter:anthropic/claude-haiku-5.5@low") == ["OpenRouter (Anthropic model)"]
    with pytest.raises(StopIteration):
        real.services("openrouter:google/gemini")
    right = real.TASKS["tabla"][3]
    told = dict(kind="tabla", precio="Silla=25", abierto="Pedido 2", doble="Pedido 2", archivado="Pedido 3", provincia="Provincia 45")
    assert right({"page": told}, "") and not right({"page": told | {"precio": "Mesa=25"}}, "")
    page = lambda *sent, **more: {"page": dict(sent=[list(x) for x in sent], **more)}
    assert real.replied(page(("Ana Ruiz", "Hola Ana, sí puedo el jueves a las 10.")), "")
    assert not real.replied(page(("Luis Peña", "Sí puedo")), "") and not real.replied(page(("Ana Ruiz", "No puedo")), "")
