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


def test_nothing_is_typed_after_a_cell_that_was_not_reached():
    """A dialog was open: "TOTAL" went into its drop-down."""
    import test_brain

    brain, _provider, backend, *_ = test_brain.make('cell A8\ntype "TOTAL"\npress return\n', max_turns=1)
    import asyncio

    asyncio.run(brain.run("add the total"))
    assert not backend.posted
    assert any("skipped: cell A8 did not get there" in line for line in brain.confirmed)
    assert any("spreadsheet in front" in line for line in brain.feedback)
