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


def test_cell_goes_through_the_name_box():
    from freefall.commands import parse_line
    from freefall.elements import ElementTable, name_box
    from freefall.point.cell import CellPointer

    cmd = parse_line("cell d2")
    assert (cmd.verb, cmd.args["text"], cmd.raw) == ("point", "cell D2", "cell D2")
    assert parse_line("Cell D2 is empty") is None and parse_line("cell phone") is None
    box = dict(role="field", title="A7", x=40, y=150, w=60, h=20)
    arrow = dict(role="combobox", title="A7", x=40, y=150, w=80, h=20)
    grid = dict(role="field", title="B2", x=300, y=700, w=60, h=20)
    table = ElementTable("t1", 1, 1000, 1000, {1: grid, 2: arrow, 3: box})
    assert name_box(table) == ("A7", 70, 160)
    assert name_box(ElementTable("t1", 1, 1000, 1000, {1: grid})) is None
    lines = []

    async def dispatch(line):
        lines.append(line)
        return True

    r = asyncio.run(CellPointer("D2", ("A7", 70, 160)).point("cell D2", frames=None, dispatch=dispatch))
    assert r.status == "done" and lines == ["click 70 160", 'type "D2\\n"']
    asyncio.run(CellPointer("D2", ("A7", 70, 160), True).point("cell D2", frames=None, dispatch=dispatch))
    assert lines[2] == "press return", "what was typed is confirmed before leaving the cell"
    b = Brain.__new__(Brain)
    for text, still_open in (("12", True), ("12\\n", False)):
        b._last_cmd = Command("type", {"text": text.replace("\\n", chr(10))}, "type")
        assert b._cell_open() is still_open


def test_a_range_is_a_cell_line_too():
    from freefall.commands import parse_line

    assert parse_line("cell a1:e7").args["text"] == "cell A1:E7"
    assert parse_line("cell A1:") is None


def test_two_turns_that_begin_with_a_cell_are_not_a_repeat(monkeypatch):
    """The name box is clicked first in both: the second turn lost its cell."""
    import asyncio

    import test_brain
    from freefall.brain import loop

    monkeypatch.setattr(loop, "name_box", lambda table: ("A1", 80, 160))
    turns = ['cell B2\ntype "a\\n"\n', 'cell D3\ntype "a\\n"\n', "cell B2:D3\nclick 5 5\n"]
    brain, _provider, backend, _ = test_brain._live(turns, max_turns=3)
    test_brain._screen_moves_after_each_action(brain)
    asyncio.run(brain.run("fill the sheet"))
    said = "".join(e.text or "" for e in backend.posted if e.kind == "unicode")
    assert said.split() == ["B2", "a", "D3", "a", "B2:D3"]
    assert not any("skipped" in line for line in brain.confirmed)
