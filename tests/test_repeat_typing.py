"""The repeat guard: typing the same text again is never progress, even when
the screen changes (live: a click, `type "125*8"` and Return sent to a chat
8 times)."""

from types import SimpleNamespace

from freefall.brain.loop import Brain


def brain(changes):
    return SimpleNamespace(
        _turn_actions=[], _prev_actions=[], _repeat_streak=0, _refused_streak=0,
        _refused_turn=False, _in_cell=False, _replaying=False, _repeat_blocked=[], feedback=[], cfg=SimpleNamespace(guide=False, dry_run=False),
        _effective=[], _double_holds=0, _double_blocked=[], _double_held=[], _fields_typed=lambda: [], _field_went_wrong=lambda: False, _turn_cmds=[], _acted_last=False, _circling=False, _typed_ever=set(), _screens={}, _typed_turns={},
        _turn_typed=False, _turn_submits=False, _retyped=False, _prev_done=False, _done_summary=None,
        ring=SimpleNamespace(changes=changes), _moves_onward=lambda: False, _repeats_typing=lambda: False,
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


def write(b, acts):
    """One turn's action lines through the guard: which ones it holds back."""
    b._turn_actions, b._double_blocked, b._repeat_blocked = [], [], []
    held = [a for a in acts if Brain._repeats(b, SimpleNamespace(as_written=a, verb=a.split()[0], args={}))]
    return held


def after(b, moved):
    b.ring.changes += 1 if moved else 0
    return Brain._after_repeat(b, b.ring.changes - (1 if moved else 0), SimpleNamespace(status="", error=""))


def test_a_batch_that_took_effect_is_not_run_twice():
    # Live: ÷ 4 = turned 1000 into 250, then deepseek-flash wrote ÷ 4 = again.
    b = brain(0)
    batch = ["press #14", "press #19", "press #30"]
    assert write(b, batch) == [] and not after(b, moved=True)
    assert write(b, batch) == batch, "the second copy is held back"
    result = SimpleNamespace(status="", error="")
    b.ring.changes += 0
    assert not Brain._after_repeat(b, b.ring.changes, result) and result.status == ""
    assert "not run a second time" in b.feedback[-1]
    # The model insists: still held, and the task stops instead of looping.
    assert write(b, batch) == batch
    result = SimpleNamespace(status="", error="")
    assert Brain._after_repeat(b, b.ring.changes, result) and result.status == "stuck"


def test_one_action_that_keeps_changing_the_screen_is_not_held():
    b = brain(0)
    for _ in range(3):
        assert write(b, ["scroll down 5"]) == []
        after(b, moved=True)


def test_the_same_press_again_and_a_refused_batch_are_not_held():
    # Live: "next month" was held on the second turn, and the date was out of reach.
    b = brain(0)
    for _ in range(3):
        assert write(b, ["press #49"] * 2) == []
        after(b, moved=True)
    b, batch = brain(0), ["press #14", "press #19"]
    b._rejected_turn = True
    assert write(b, batch) == [] and not after(b, moved=True)
    assert write(b, batch) == [], "part of it never ran"


def test_new_text_on_a_screen_that_looks_the_same_is_progress():
    b = brain(0)
    b._screens = {frozenset({"list"}): 7}
    b._circling = True
    assert not turn(b, ['type #21 "Row 9"', "press #22"]), "a new row below the window"
    assert b._screens == {frozenset({"list"}): 0}
    b._circling = True
    assert turn(b, ['type #21 "Row 9"', "press #22"]), "the same text again is not"
