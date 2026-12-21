"""The repeat guard: typing the same text again is never progress, even when
the screen changes (live: a click, `type "125*8"` and Return sent to a chat
8 times)."""

from types import SimpleNamespace

from freefall.brain.loop import Brain


def brain(changes):
    return SimpleNamespace(
        _turn_actions=[], _prev_actions=[], _repeat_streak=0, _refused_streak=0,
        _refused_turn=False, _repeat_blocked=[], feedback=[], cfg=SimpleNamespace(guide=False),
        ring=SimpleNamespace(changes=changes),
    )


def turn(b, acts, moved=True):
    b._turn_actions = list(acts)
    b.ring.changes += 1 if moved else 0
    return Brain._after_repeat(b, b.ring.changes - (1 if moved else 0), SimpleNamespace(status="", error=""))


def test_repeated_typing_counts_even_when_the_screen_changed():
    b = brain(0)
    acts = ["click 500 900", 'type "125*8"', "press return"]
    turn(b, acts)
    turn(b, acts)
    assert b._repeat_streak == 1 and b.feedback, "warned on the first repeat"


def test_a_click_that_changes_the_screen_is_progress():
    b = brain(0)
    for _ in range(5):
        turn(b, ["click 900 700"])
        assert b._repeat_streak == 0


def test_different_actions_reset():
    b = brain(0)
    turn(b, ['type "a"'])
    turn(b, ['type "b"'])
    assert b._repeat_streak == 0
