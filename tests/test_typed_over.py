"""Text added after what a field already held is said, so a replacement is not left glued to it."""

from types import SimpleNamespace

from freefall.brain.loop import Brain, element_name, element_role


def note(held, text, now):
    field = {"role": "AXTextField", "title": "Texto", "value": now}
    me = SimpleNamespace(_typed_into=[(element_role(field), element_name(field), held, text)], feedback=[])
    Brain._note_joined(me, [field])
    assert me._typed_into == []
    return me.feedback


def test_a_value_left_glued_to_the_old_one_is_said():
    (said,) = note("Vacaciones", "Verano 2026", "VacacionesVerano 2026")
    assert "already held" in said and "ctrl+a" in said


def test_a_replaced_value_is_fine():
    assert note("Vacaciones", "Verano 2026", "Verano 2026") == []
