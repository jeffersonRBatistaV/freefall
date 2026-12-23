"""What each model call carries: nothing twice, nothing the task cannot use."""

import asyncio
from io import BytesIO
from types import SimpleNamespace

from PIL import Image

from freefall.brain.loop import Brain
from freefall.capture.ring import FrameRing
from freefall.brain.prompt import CONFIRMED_CHARS, DRAW_IN_APP, DRAW_SECTION, may_draw, shorter, system_prompt
from freefall.commands import parse_line
from freefall.elements import parse_table
from freefall.server.dispatch import needs_no_second_look
from freefall.types import Frame


def table(*els):
    return parse_table(
        {
            "table": "t",
            "frame_seq": 1,
            "frame": [1000, 1000],
            "elements": [{"n": i, "x": 10, "y": 10 * i, "w": 20, "h": 8, **e} for i, e in enumerate(els, 1)],
        }
    )


def test_text_that_says_nothing_new_is_left_out():
    lines = table(
        {"role": "link", "title": "Trips"},
        {"role": "text", "title": "Trips"},
        {"role": "text"},
        {"role": "text", "title": "3 results"},
        {"role": "button"},
        {"role": "button", "title": "Close"},
        {"role": "button", "title": "Close"},
    ).lines(lean=True)
    assert [line.split(" @")[0] for line in lines] == [
        '#1 link "Trips"',
        '#4 text "3 results"',
        "#5 button",
        '#6 button "Close"',
        '#7 button "Close"',
    ]


def test_drawing_help_goes_only_with_a_task_that_may_draw():
    assert may_draw("dibuja una casa en Paint", "es") and may_draw("circle the save button", "en")
    assert may_draw("nashi mne kota", "ru"), "an unknown language always gets it"
    assert may_draw("nashi mne kota", "") and may_draw("dibuja un gato", "")
    assert not may_draw("pon una canción en youtube", "es") and not may_draw("abre la carpeta de fotos", "")
    full, lean = system_prompt(platform="windows"), system_prompt(platform="windows", drawing=False)
    assert DRAW_SECTION not in lean and DRAW_IN_APP not in lean
    assert "Never draw a signature" in lean and 'answer "text"' in lean
    assert len(lean) < len(full) - 1200


def test_a_long_command_is_not_sent_whole_again():
    line = 'type "' + "x" * 900 + '" (refused: background mode)'
    assert len(shorter(line)) <= CONFIRMED_CHARS and shorter(line).endswith("(refused: background mode)")
    assert shorter("press return") == "press return"


def test_a_zoom_of_most_of_the_screen_sends_no_second_picture():
    buf = BytesIO()
    Image.new("RGB", (1000, 600)).save(buf, "JPEG")
    frame = Frame(jpeg=buf.getvalue(), width=1000, height=600, t=0.0)

    class Fake:
        ring = type("R", (), {"newest": staticmethod(lambda: None)})()
        ax_chain = None

    for line, pictures in (("inspect 0 0 1000 600", 0), ("inspect 0 0 300 200", 1)):
        b = Fake()
        b.feedback, b.extra_images = [], []
        Brain._inspect(b, parse_line(line), frame)
        assert len(b.extra_images) == pictures
        assert bool(b.feedback) == (not pictures)


def test_a_page_just_opened_is_waited_for_until_it_stops_changing(monkeypatch):
    """One model call used to be spent on the page as it was before."""
    now, ring = [10.0], FrameRing()
    endless = False

    async def sleep(s):
        now[0] += s
        if 11.0 <= now[0] <= 12.0 or endless:
            ring.push(Frame(jpeg=b"x%d" % int(now[0] * 100), width=9, height=9, t=now[0], changed=True))

    monkeypatch.setattr("freefall.brain.loop.asyncio.sleep", sleep)
    me = SimpleNamespace(
        killswitch=SimpleNamespace(stopped=False), clock=SimpleNamespace(now=lambda: now[0]), ring=ring
    )
    asyncio.run(Brain._page_loaded(me, 10.0))
    assert 13.0 <= now[0] <= 13.5
    endless, t = True, now[0]  # a video
    asyncio.run(Brain._page_loaded(me, t))
    assert 5.9 <= now[0] - t <= 6.2


def test_a_second_look_only_where_something_could_be_wrong():
    opened = ['open "https://example.com/results?q=x" (ok)', 'press #4 (link "x") (ok)', 'done "Playing" (ok)']
    assert needs_no_second_look("pon una canción en youtube", opened)
    assert not needs_no_second_look("pon una canción y sube el volumen", opened), "two parts"
    assert not needs_no_second_look("¿cuánto cuesta?", opened), "a fact the user asked for"
    assert not needs_no_second_look("play a song", [*opened, 'type "x" (ok)']), "it wrote something"
    assert not needs_no_second_look("play a song", [*opened, "click 5 5 (failed: stale_target)"])
    assert not needs_no_second_look("play a song", opened * 3), "a long way round"
