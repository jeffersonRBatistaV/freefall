"""A task that moves between the apps the user ticked."""

from types import SimpleNamespace

from freefall.brain.prompt import build_context
from freefall.types import Frame


def test_the_planner_knows_where_it_is_and_where_it_may_go():
    frame = Frame(jpeg=b"", width=10, height=10, t=0.0)
    parts = dict(task="t", frame=frame, turn=1, max_turns=2, held="none", confirmed=[], feedback=[])
    text = build_context(**parts, apps=("chrome", ["soffice.bin"]))
    assert "You are in chrome" in text and 'write open "soffice.bin"' in text
    assert "You are in" not in build_context(**parts)


def test_the_app_changes_only_to_one_the_user_ticked():
    from freefall.server.dispatch import SessionBrain

    s = SimpleNamespace(target_app="chrome", apps=["chrome", "EXCEL"])
    brain = SessionBrain.__new__(SessionBrain)
    brain.executor = SimpleNamespace(s=s)
    assert brain.usable_apps() == ("chrome", ["EXCEL"])
    s.apps = []
    assert brain.usable_apps() is None
