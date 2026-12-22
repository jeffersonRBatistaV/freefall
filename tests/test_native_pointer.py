"""Pointing with the planner's own model, and repairing a field it filled."""

import asyncio
from io import BytesIO
from types import SimpleNamespace

from PIL import Image

from freefall.brain.loop import Brain
from freefall.commands import Command
from freefall.point import native
from freefall.types import Frame


def _frame(w=1000, h=800):
    out = BytesIO()
    Image.new("RGB", (w, h), "white").save(out, "JPEG")
    return Frame(jpeg=out.getvalue(), width=w, height=h, t=0.0)


class Model:
    name = "deepseek:deepseek-flash"

    def __init__(self, *replies):
        self.replies, self.asked = list(replies), []

    async def stream(self, messages, *, images=(), max_tokens=0):
        self.asked.append(images[0])
        yield self.replies.pop(0)


def _point(instruction, *replies):
    model, lines = Model(*replies), []

    async def dispatch(line):
        lines.append(line)
        return True

    r = asyncio.run(
        native.NativePointer(model).point(
            instruction, frames=SimpleNamespace(newest=_frame), dispatch=dispatch, should_stop=lambda: False
        )
    )
    return r, lines, model


def test_the_second_look_corrects_the_first():
    # 500,500 of 1000x800 is 500,400; the crop starts at 150,150 and is 700x500.
    r, lines, model = _point("Click cell B5", "<|point|>[[500,500]]<|/point|>", "<|point|>[[500,540]]<|/point|>")
    assert r.status == "done" and lines == ["click 500 420"]
    assert (model.asked[1].width, model.asked[1].height) == (1400, 1000)


def test_a_second_look_without_a_point_keeps_the_first():
    assert _point("Double-click on cell B5", "[[500,500]]", "It is right.")[1] == ["double 500 400"]
    assert _point("Right click the icon", "[[500,500]]", "It is right.")[1] == ["click 500 400 right"]


def test_no_target_no_click():
    r, lines, _ = _point("Click the moon", "There is no moon.")
    assert r.status == "impossible" and lines == []


def _brain(value, *cmds):
    b = Brain.__new__(Brain)
    b._turn_cmds = list(cmds)
    b.table = {23: {"role": "field", "value": value}}
    b._typed_fields = b._fields_typed()
    return b


def test_a_field_that_holds_something_else_may_be_written_again():
    lines = (
        Command("el_click", {"el": 23}, "click #23"),
        Command("press", {"keys": "ctrl+a"}, "press ctrl+a"),
        Command("type", {"text": "+54 1155501234"}, 'type "+54 1155501234"'),
    )
    assert _brain("+54 1155501234o", *lines)._field_went_wrong()
    assert not _brain("+54 1155501234", *lines)._field_went_wrong()
    assert not _brain("", *lines)._field_went_wrong()  # an emptied box: the message was sent
    # Typed at the end of what was there: again would double it.
    assert not _brain("+54 1155501234o", lines[0], lines[2])._field_went_wrong()
