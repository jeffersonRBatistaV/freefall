"""What each model call carries: nothing twice, nothing the task cannot use."""

from io import BytesIO

from PIL import Image

from freefall.brain.loop import Brain
from freefall.brain.prompt import CONFIRMED_CHARS, DRAW_IN_APP, DRAW_SECTION, may_draw, shorter, system_prompt
from freefall.commands import parse_line
from freefall.elements import parse_table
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
    assert not may_draw("pon una canción en youtube", "es")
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
