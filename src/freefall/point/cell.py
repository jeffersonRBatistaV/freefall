"""Go to a spreadsheet cell through the name box: no aiming, no model."""

from __future__ import annotations

from .dexter import PointResult


class CellPointer:
    name = "cell"

    def __init__(self, cell: str, box: tuple[str, int, int], commit: bool = False) -> None:
        self.cell, self.box, self.commit = cell, box, commit

    async def point(self, instruction, *, frames, dispatch, should_stop=lambda: False, stop_after_press=False):
        lines = [f"click {self.box[1]} {self.box[2]}", f'type "{self.cell}\\n"']
        if self.commit:
            lines.insert(0, "press return")
        for i, line in enumerate(lines):
            if should_stop():
                return PointResult("stopped", lines=lines[:i])
            if not await dispatch(line):
                return PointResult("error", "the name box did not take the cell", i, lines=lines[: i + 1])
        return PointResult("done", self.cell, len(lines), lines=lines)
