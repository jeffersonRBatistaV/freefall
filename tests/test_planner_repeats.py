"""Repeat detection also applies to failed completion checks and app sessions (#95)."""

import asyncio

import pytest

from freefall.config import Config
from freefall.providers.fake import FakeProvider
from freefall.server.session import Session
from freefall.types import Frame
from test_brain import _clicks, _live, _screen_moves_after_each_action


@pytest.mark.parametrize("limit", [3, 6])
def test_a_failed_done_check_does_not_reset_repeated_clicks(limit):
    brain, provider, backend, _ = _live('click 746 519\ndone "opened"\n', max_turns=limit)
    result = asyncio.run(brain.run("open the video"))
    assert result.status == "stuck" and result.turns == 3
    assert _clicks(backend) == 2 and len(provider.calls) == 3
    assert "click 746 519" in result.error
    feedback = provider.calls[2]["messages"][1].content
    # The click changed nothing, so done was refused before the verifier (public #624).
    assert "changed nothing on screen" in feedback and "exactly the same actions" in feedback


def test_a_failed_verifier_check_does_not_reset_repeated_actions():
    """Typing is outside the no-change check: the verifier refuses the first
    done. The second turn types the same text again, so its done is refused
    before the verifier (public #1313), and the repeat still counts."""
    brain, provider, backend, _ = _live('type "video"\ndone "opened"\n', max_turns=6)
    result = asyncio.run(brain.run("open the video"))
    assert result.status == "stuck" and result.turns == 3 and len(provider.calls) == 3
    assert "Verifier thinks" in provider.calls[1]["messages"][1].content
    feedback = provider.calls[2]["messages"][1].content
    assert "done after typing exactly the same text" in feedback and "exactly the same actions" in feedback


def test_shorter_third_attempt_reports_only_the_skipped_prefix():
    pair = "click 1 1\nclick 20 20\n"
    brain, _, backend, _ = _live([pair, pair, "click 1 1\n"])
    result = asyncio.run(brain.run("select"))
    # A batch of two or more never runs twice in a row (59f88ea).
    assert result.status == "stuck" and _clicks(backend) == 2
    assert "click 1 1" in result.error and "click 20 20" not in result.error


def test_a_repeated_done_batch_is_stuck_even_when_the_screen_moves():
    """Live (public #95): a skip-ad click under a playing video, and a chat
    that keeps scrolling, move the screen every turn. Once the model said done
    for these actions, the same batch again is a loop, not progress. A wizard
    that clicks Next without claiming done is still progress (see
    test_the_same_click_that_keeps_changing_the_screen_is_not_stuck)."""
    brain, provider, backend, _ = _live('click 746 519\ndone "finished"\n', max_turns=6)
    _screen_moves_after_each_action(brain)
    result = asyncio.run(brain.run("skip the ad"))
    assert result.status == "stuck" and result.turns == 3 and len(provider.calls) == 3
    assert _clicks(backend) == 2 and "click 746 519" in result.error


def test_retries_with_a_changed_screen_can_make_progress():
    """Main's wizard case, kept beside the skip-ad one above (found in
    review): one done the verifier refused does not make the next clicks a
    loop. Next is clicked again without claiming done, and each click changes
    the screen: that is progress, as on main."""
    script = ['click 746 519\ndone "finished"\n'] + ["click 746 519\n"] * 4
    brain, _, backend, _ = _live(script, max_turns=5)
    _screen_moves_after_each_action(brain)
    result = asyncio.run(brain.run("finish the setup wizard"))
    assert result.status != "stuck" and result.turns == 5 and _clicks(backend) == 5, result


def test_a_refused_done_then_the_same_click_with_no_screen_change_is_stuck():
    # Without a screen change the old rule still holds: stuck at 3, 2 clicks.
    script = ['click 746 519\ndone "finished"\n'] + ["click 746 519\n"] * 4
    brain, _, backend, _ = _live(script, max_turns=5)
    result = asyncio.run(brain.run("finish the setup wizard"))
    assert result.status == "stuck" and result.turns == 3 and _clicks(backend) == 2


def test_a_failed_done_check_does_not_settle_twice():
    brain, _, _, _ = _live('click 746 519\ndone "opened"\n', max_turns=2)
    calls = []

    async def settle():
        calls.append(True)

    brain._settle = settle
    result = asyncio.run(brain.run("open the video"))
    assert result.status == "unverified" and len(calls) == 2


@pytest.mark.parametrize("verb", ["type", "write"])
def test_stuck_error_omits_typed_text(verb):
    # Regression suggested by @5aranx in #274. Keep comparison on the original lines.
    brain, _, _, _ = _live(f'click 1 1\n{verb} "sample message"\n')
    result = asyncio.run(brain.run("fill the box"))
    assert result.status == "stuck" and "click 1 1" in result.error
    assert "type [redacted]" in result.error and "sample message" not in result.error


def test_different_text_after_two_attempts_is_still_a_new_action():
    brain, _, backend, _ = _live(['type "one"\n', 'type "one"\n', 'type "two"\n'], max_turns=3)
    asyncio.run(brain.run("fill the box"))
    assert [e.text for e in backend.posted if e.kind == "unicode"] == ["one", "one", "two"]


@pytest.mark.parametrize("rest", ["", 'click 30 10\ndone "selected"\n'])
def test_app_skips_just_the_repeated_line_and_finishes_the_check(rest):
    async def run():
        s = Session(Config(provider="fake", decider="fake"))
        s.local = False
        s.ring.push(Frame(b"test", 80, 60, 0))
        sent, started, finished = [], [], []

        async def emit(kind, **data):
            if kind == "computer.safety.started":
                started.append(data["cmd_id"])
            if kind == "computer.safety.finished":
                finished.append((data["cmd_id"], data["outcome"]))

        async def request(key, kind, timeout, *, cmds):
            sent.append(cmds[0]["line"])
            return {"ok": True}

        s.emit, s.request = emit, request
        try:
            click = "click 1 1\n"
            brain = s.brain(model=FakeProvider(script=[click, click, click + rest]))
            result = await brain.run("select the button")
            assert result.status == ("done" if rest else "stuck")
            assert sent == ["click 1 1", "click 1 1", *rest.splitlines()]
            assert [cmd_id for cmd_id, _ in finished] == started
            assert finished[2][1] == "block"
            assert not brain.killswitch.stopped
        finally:
            await s.close()

    asyncio.run(run())


def test_typing_the_same_thing_in_a_cycle_stops():
    # Live: a form refused a phone number and the same number went in for five minutes.
    one, two = 'click 1 1\ntype "+54 11 5550"\n', "click 30 30\n"
    brain, _, _, _ = _live([one, two] * 10, max_turns=20)
    result = asyncio.run(brain.run("save the profile"))
    assert result.status == "stuck" and "same thing 5 times" in result.error and "5550" not in result.error


def test_a_turn_that_only_starts_like_the_last_one_runs_whole():
    # Live: the skipped click left the next text in another field.
    brain, _, backend, _ = _live(["click 1 1\nclick 2 2\n", "click 1 1\nclick 3 3\n"], max_turns=2)
    asyncio.run(brain.run("fill the form"))
    assert _clicks(backend) == 4


def test_inspect_looks_at_the_newest_picture():
    from io import BytesIO
    from types import SimpleNamespace

    from PIL import Image

    from freefall.brain.loop import Brain
    from freefall.types import Frame

    def picture(color):
        buf = BytesIO()
        Image.new("RGB", (100, 100), color).save(buf, "JPEG")
        return Frame(jpeg=buf.getvalue(), width=100, height=100, t=1.0)

    old, new = picture("red"), picture("blue")
    brain = SimpleNamespace(ring=SimpleNamespace(newest=lambda: new), extra_images=[], feedback=[], ax_chain=None)
    Brain._inspect(brain, SimpleNamespace(args={"x": 0, "y": 0, "w": 50, "h": 50}), old)
    r, _, b = Image.open(BytesIO(brain.extra_images[0].jpeg)).getpixel((5, 5))
    assert b > 200 > r, brain.feedback


def test_the_model_is_told_what_changed_and_when_it_goes_in_circles():
    from types import SimpleNamespace

    from freefall.brain.loop import Brain

    b = SimpleNamespace(_shown=None, _acted_last=True, _screens={}, feedback=[])
    cart, empty = frozenset({'button "Add"', 'text "Cart: 2"'}), frozenset({'button "Add"', 'text "Cart: empty"'})
    for shown in (empty, cart):
        Brain._note_screen_change(b, shown)
    assert 'new: text "Cart: 2"' in b.feedback[0] and 'gone: text "Cart: empty"' in b.feedback[0]
    assert "circles" not in "".join(b.feedback)
    for shown in (empty, cart, empty, cart, empty, cart):
        Brain._note_screen_change(b, shown)
    assert "circles" in b.feedback[-1]
    # It is reminded of the values on the screens it is not on.
    b.feedback = []
    dark, stats = frozenset({'checkbox "Dark" = "on"'}), frozenset({'checkbox "Share" = "off"'})
    for shown in (dark, stats, dark, stats, dark, stats):
        Brain._note_screen_change(b, shown)
    assert any('said' in f and 'checkbox "Dark" = "on"' in f for f in b.feedback)
    assert not b._circling
    # Waiting for a slow page is not going in circles.
    b._acted_last, b.feedback = False, []
    for _ in range(5):
        Brain._note_screen_change(b, cart)
    assert b.feedback == []


def _judging(reply, ran=('click #3 [button "Archive Olmos"] (ok)',)):
    from types import SimpleNamespace

    from freefall.server import dispatch

    class Provider:
        asked = []

        async def stream(self, messages, *, images=(), max_tokens=0):
            self.asked.append(messages[1].text if hasattr(messages[1], "text") else messages[1].content)
            yield reply

    b = dispatch.Brain.__new__(_server_brain())
    frame = SimpleNamespace(seq=1, width=10, height=10)
    vars(b).update(
        cfg=SimpleNamespace(done_threshold=0.5), decider=SimpleNamespace(name="local"), confirmed=list(ran),
        ring=SimpleNamespace(newest=lambda: frame), _judged=0, killswitch=SimpleNamespace(stopped=False),
        elements=None, task="archive Olmos and Tapia", said=[], provider=Provider(), feedback=[], space="pixels",
        note_task_id=None, tasks=SimpleNamespace(active=lambda: None), _log=lambda *a, **k: None,
    )
    return b


def _server_brain():
    from freefall.brain.loop import Brain
    from freefall.server import dispatch

    return next(c for c in vars(dispatch).values() if isinstance(c, type) and issubclass(c, Brain) and c is not Brain)


def test_a_done_is_judged_apart_when_no_fast_model_does(monkeypatch):
    from freefall.brain.loop import Brain

    async def rules(self, summary):
        return 0.5

    monkeypatch.setattr(Brain, "_verify_done", rules)
    b = _judging("Olmos: yes. Tapia: never archived.\nNO: Tapia was not archived.")
    assert asyncio.run(b._verify_done("both archived")) == 0.0
    assert "Tapia was not archived" in b.feedback[0]
    assert "Archive Olmos" in b.provider.asked[0]
    b = _judging("Both lines ran.\nYES")
    assert asyncio.run(b._verify_done("both archived")) == 0.5 and not b.feedback
    # A question answered without acting needs no second look.
    b = _judging("NO: whatever", ran=())
    assert asyncio.run(b._verify_done("it is 5")) == 0.5
