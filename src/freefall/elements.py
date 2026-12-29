"""Accessibility element tables from the client (`ax.elements`, PROTOCOL.md).

The client reads the target app's accessibility tree into a numbered table
(id, role, name, value, enabled, rect in the frame's pixels) and pushes it
when it changes. The planner gets it next to the screenshot and may act on an
element by id (`press #12`, `type #7 "Jev"`, `focus #3`) instead of guessing
pixels. The client re-reads the element before acting and refuses with
`stale_target` when its role, name or frame changed since the table.

Privacy: tables are accepted only from a client that limits capture and input
to one target app; the client reads only that app's process. Elements whose
centre is outside the frame are dropped here as well, so nothing the
screenshot does not show reaches a model through the table.
"""

from __future__ import annotations

import asyncio
import re
import time
import unicodedata
from collections.abc import Iterator
from dataclasses import dataclass, field
from typing import Any

from .commands import element_name, element_role, quote

# Password field roles (macOS AXSecureTextField; "password" from the Windows
# and Linux clients; AT-SPI's own name, password text).
SECURE_ROLES = {"AXSecureTextField", "password text", "password"}
PASSIVE_ROLES = frozenset({"text", "image", "row", "group"})
MAX_ELEMENTS = 150  # what the prompt may carry; the client sends at most this many
MAX_WIRE_ELEMENTS = 300  # a table longer than this is refused outright
MAX_TEXT = 200
PROMPT_VALUE_CHARS = 60
ROW_H = 40  # taller than this it is no row of a table: only what is level with its middle is beside it
OPTIONS = "options: "
OUT_OF_VIEW = "(the rest of the page, out of view; lines work on it without scrolling)"
GOES_ON = "(the page goes on: scroll to read more)"
# help: the AX help text (tooltip); ancestor: the nearest named ancestor of an
# element without a name of its own; dialog: the title and text of the dialog,
# sheet or alert around it. The safety gate reads all three.
TEXT_KEYS = ("title", "label", "placeholder", "id", "value", "help", "ancestor", "dialog")
# layer: the open menu, popover, sheet or dialog an element sits in. The
# client lists those elements first; the prompt marks them, so the model
# targets what is on top instead of a control behind it with the same name.
LAYERS = ("menu", "popover", "sheet", "dialog")
ACTIONABLE = {
    "AXButton",
    "AXCheckBox",
    "AXRadioButton",
    "AXMenuItem",
    "AXMenuButton",
    "AXPopUpButton",
    "AXLink",
    "AXDisclosureTriangle",
    "AXTab",
    "AXTextField",
    "AXSecureTextField",
    "AXTextArea",
    "AXSearchField",
    "AXComboBox",
    "AXCell",
    "AXRow",
    "AXSlider",
    "AXIncrementor",
    "AXColorWell",
}


def _printable_chars(text: str) -> Iterator[str]:
    for ch in text:
        if ch.isprintable():
            yield ch
        elif unicodedata.category(ch) != "Cf":
            yield " "


def _clean_text(v: Any) -> str | None:
    """One line of printable text, capped; None when empty or not a string.
    Format characters (zero-width space and joiners, soft hyphen, direction
    marks) are dropped rather than spaced, so "Se\u200bnd" reads as Send for
    the safety gate instead of "Se nd"."""
    if not isinstance(v, str):
        return None
    # Format characters are never printable. A printable label still needs
    # its spaces collapsed before applying the length cap.
    if not v.isprintable():
        v = "".join(_printable_chars(v))
    return " ".join(v.split())[:MAX_TEXT] or None


def _int(v: Any) -> int | None:
    return v if type(v) is int and -(2**31) <= v < 2**31 else None


def _middle(el: dict) -> float:
    return el["y"] + el["h"] / 2


def _said(n: int, el: dict) -> str:
    """`#7 field "Name" = "Laura"`."""
    name, value = element_name(el), el.get("value")
    line = f"#{n} {element_role(el)}"
    if name:
        # A message is read whole: its end says what to correct.
        line += " " + quote(name[: MAX_TEXT if element_role(el) == "text" else PROMPT_VALUE_CHARS])
    if value and value != name:
        line += " = " + quote(value[:PROMPT_VALUE_CHARS])
    # What a web list holds, told by the browser: no press to see it.
    if (el.get("label") or "").startswith(OPTIONS):
        line += f" ({el['label']})"
    if el.get("enabled") is False:
        line += " (disabled)"
    return line


@dataclass
class ElementTable:
    table: str  # the client's id for this table; element commands carry it back
    frame_seq: int
    width: int  # the frame size the rects are in
    height: int
    elements: dict[int, dict]
    truncated: bool = False
    t: float = field(default_factory=time.monotonic)
    # Of a web page, what is scrolled out of view: a line on it works, but it
    # is not in the picture, so only a list that says so tells it (`rows`).
    rest: dict[int, dict] = field(default_factory=dict)

    def get(self, n: int) -> dict | None:
        return self.elements.get(n) or self.rest.get(n)

    def __len__(self) -> int:
        return len(self.elements)

    def fits(self, width: int, height: int) -> bool:
        return (self.width, self.height) == (width, height)

    def shown(self) -> frozenset[str]:
        """What the elements say, without number or place: two equal ones are
        the same screen."""
        out = set()
        for el in self.elements.values():
            name, value = element_name(el), el.get("value")
            if name or value:
                s = f"{element_role(el)} {quote((name or '')[:MAX_TEXT])}"
                if value and value != name:
                    s += f" = {quote(value[:PROMPT_VALUE_CHARS])}"
                out.add(s + (" (disabled)" if el.get("enabled") is False else ""))
        return frozenset(out)

    def lines(self, space: str = "pixels", limit: int = MAX_ELEMENTS, lean: bool = False) -> list[str]:
        return list(self.numbered(space, limit, lean).values())

    def numbered(self, space: str = "pixels", limit: int = MAX_ELEMENTS, lean: bool = False) -> dict[int, str]:
        """Compact prompt lines: `#2 button "Search" @734,144`, by number.

        The point is the element's centre in the coordinate space the model
        writes (pixels or the 0-1000 grid), so it can match ids to the image.
        """
        out = {}
        named: set[str] = set()
        for n, el in list(self.elements.items())[:limit]:
            # Nothing to read or press, or what a control above already says.
            if lean and element_role(el) in PASSIVE_ROLES and not el.get("value"):
                said = element_name(el)
                if not said or said in named:
                    continue
            named.add(element_name(el) or "")
            cx, cy = el["x"] + el["w"] // 2, el["y"] + el["h"] // 2
            if space == "norm1000":
                cx, cy = round(cx * 1000 / max(1, self.width)), round(cy * 1000 / max(1, self.height))
            line = _said(n, el)
            if el.get("layer"):
                line += f" (in open {el['layer']})"
            out[n] = f"{line} @{cx},{cy}"
        return out

    def loading(self) -> bool:
        """The browser extension says the page is still arriving."""
        return any(element_role(e) == "document" and e.get("value") == "loading" for e in self.elements.values())

    def page(self) -> frozenset[str]:
        """What the page or document says, without the program's own bars."""
        docs = [e for e in self.elements.values() if element_role(e) == "document"]
        if not docs:
            return self.shown()
        d = max(docs, key=lambda e: e["w"] * e["h"])

        def within(e: dict) -> bool:
            x, y = e["x"] + e["w"] // 2, e["y"] + e["h"] // 2
            return e is not d and d["x"] <= x < d["x"] + d["w"] and d["y"] <= y < d["y"] + d["h"]

        inside = {n: e for n, e in self.elements.items() if within(e)}
        return ElementTable(self.table, self.frame_seq, self.width, self.height, inside).shown()

    def rows(self) -> list[tuple[str, list[int]]]:
        """The screen as it reads, a line for each row of it and the controls
        in it: `Olmos | 2481 | #7 button "Archive"`. Which of ten equal
        buttons is Olmos's, and a table's repeated words, are only told so."""
        out = self._rows(self.elements)
        if self.rest:
            out += [(OUT_OF_VIEW, []), *self._rows(self.rest)]
            if len(self.elements) + len(self.rest) >= MAX_ELEMENTS:
                out.append((GOES_ON, []))
        return out

    def _rows(self, elements: dict[int, dict]) -> list[tuple[str, list[int]]]:
        controls = {element_name(e) for e in elements.values() if element_role(e) not in PASSIVE_ROLES}
        parts = []
        for n, el in elements.items():
            role, name = element_role(el), element_name(el)
            if role in ("text", "image", "group"):
                said = el.get("value") or name
                if not said or (name in controls and not el.get("value")):
                    continue  # nothing to read, or the label of a control that says it
                parts.append((el, f"{role} {quote(said)}" if role == "image" else said, []))
            else:
                parts.append((el, _said(n, el), [n]))
        out: list[tuple[str, list[int]]] = []
        for layer in (*LAYERS, None):
            group: list[tuple[dict, str, list[int]]] = []
            lines = []
            here = [p for p in parts if p[0].get("layer") == layer]
            for part in [p for p in here if p[0]["h"] > 3 * ROW_H]:
                lines.append([part])  # a whole document or list is beside nothing
            rows = [p for p in here if p[0]["h"] <= 3 * ROW_H]
            for part in sorted(rows, key=lambda p: (_middle(p[0]), p[0]["x"])):
                first = group[0][0] if group else part[0]
                if group and abs(_middle(part[0]) - _middle(first)) <= min(part[0]["h"], first["h"], ROW_H) / 2:
                    group.append(part)
                else:
                    group = [part]
                    lines.append(group)
            for g in lines:
                g.sort(key=lambda p: p[0]["x"])
                text = " | ".join(p[1] for p in g)
                out.append((f"(in open {layer}) {text}" if layer else text, [n for p in g for n in p[2]]))
        return out

    def state_text(self, limit: int = 40) -> str:
        """Names and values for a decision question ("App state ...")."""
        parts = []
        for el in list(self.elements.values())[:limit]:
            name, value = element_name(el), el.get("value")
            if not (name or value):
                continue
            s = f"{element_role(el)} {quote(name[:40])}" if name else element_role(el)
            if value and value != name:
                s += f" = {quote(value[:PROMPT_VALUE_CHARS])}"
            parts.append(s)
        return "; ".join(parts)


FIELDS = ("field", "textfield", "textarea", "searchfield", "securetextfield", "password")
WRITTEN = (*FIELDS, "combobox", "cell")


def named(table: ElementTable, name: str, role: str | None = None, write: bool = False) -> list[int]:
    """The controls a person would mean by `name`: called exactly that, else
    starting like that, else holding it. In what is open on top first, and
    text that does nothing last. More than one: they cannot be told apart."""
    want, best = " ".join(name.split()).casefold(), {}
    for n, el in (*table.elements.items(), *table.rest.items()):
        kind = element_role(el)
        if role and role.casefold() != kind or write and not role and kind not in WRITTEN:
            continue
        for said in {" ".join(x.split()).casefold() for x in (element_name(el), el.get("label") or "") if x}:
            if want in said:
                how = 0 if said == want else 1 if said.startswith(want) else 2
                # press "Search": the button, not the field of that name.
                still = kind in PASSIVE_ROLES and kind != "row", how, not write and kind in FIELDS
                rank = (*still, n in table.rest, el.get("enabled") is False, not el.get("layer"))
                best[n] = min(rank, best.get(n, rank))
    top = min(best.values(), default=None)
    return [n for n, rank in best.items() if rank == top]


_CELL = re.compile(r"[A-Z]{1,3}[1-9]\d{0,6}(:[A-Z]{1,3}[1-9]\d{0,6})?$")


def name_box(table) -> tuple[str, int, int] | None:
    """(selected cell, x, y) of a spreadsheet's name box: the topmost field
    that reads like "B5". Its number changes with every cell, its place not."""
    boxes = []
    for el in table.elements.values() if table else ():
        said = str(el.get("value") or el.get("title") or el.get("label") or "").strip()
        if el["role"] in ("field", "combobox", "AXTextField", "AXComboBox") and _CELL.match(said):
            if el["y"] < table.height / 3:
                boxes.append((said, el["x"] + el["w"] // 2, el["y"] + el["h"] // 2))
    # The leftmost of the two at one height is the text, not its arrow.
    return min(boxes, key=lambda b: (b[2], b[1]), default=None)


def parse_table(data: dict) -> ElementTable:
    """Validate an `ax.elements` payload. Raises ValueError when malformed.

    Keeps elements whose centre lies inside the frame and caps the table at
    MAX_ELEMENTS in the client's order (actionable and enabled first).
    """
    table, seq, frame, els = data.get("table"), data.get("frame_seq"), data.get("frame"), data.get("elements")
    if not (isinstance(table, str) and 0 < len(table) <= 64 and table.isprintable()):
        raise ValueError("invalid element table id")
    if _int(seq) is None or seq < 0:
        raise ValueError("invalid element table frame_seq")
    if not (isinstance(frame, list) and len(frame) == 2 and all(_int(v) is not None and v > 0 for v in frame)):
        raise ValueError("invalid element table frame size")
    if not isinstance(els, list) or len(els) > MAX_WIRE_ELEMENTS:
        raise ValueError("invalid or oversized element list")
    w, h = frame
    out: dict[int, dict] = {}
    rest: dict[int, dict] = {}
    seen: set[int] = set()
    for e in els:
        if not isinstance(e, dict):
            raise ValueError("invalid element")
        n, role = _int(e.get("n")), _clean_text(e.get("role"))
        box = [_int(e.get(k)) for k in ("x", "y", "w", "h")]
        if n is None or n < 1 or role is None or None in box or n in seen:
            raise ValueError("invalid element")
        seen.add(n)
        x, y, ew, eh = box
        away = e.get("off") is True
        if ew <= 0 or eh <= 0 or not (away or (0 <= x + ew // 2 < w and 0 <= y + eh // 2 < h)):
            continue  # not on the frame: the model cannot see it, so it does not get it
        el: dict[str, Any] = {"role": role[:64], "x": x, "y": y, "w": ew, "h": eh}
        # A password field is listed by role and frame only, so the gate can
        # name it; whatever text a client sent with it is dropped.
        for k in () if role in SECURE_ROLES else TEXT_KEYS:
            v = _clean_text(e.get(k))
            if v:
                el[k] = v
        if e.get("enabled") is False:
            el["enabled"] = False
        if e.get("layer") in LAYERS:
            el["layer"] = e["layer"]
        if away and role in SECURE_ROLES:
            continue
        (rest if away else out)[n] = el
        if len(out) + len(rest) >= MAX_ELEMENTS:
            break
    capped = len(out) >= MAX_ELEMENTS and len(els) > len(out)
    return ElementTable(table, seq, w, h, out, truncated=data.get("truncated") is True or capped, rest=rest)


class ElementStore:
    """The newest table from the client, and a way to wait for one that
    matches a frame (the client reads AX right after it sends the frame)."""

    def __init__(self) -> None:
        self.latest: ElementTable | None = None
        self._changed = asyncio.Event()  # frame updates, including unchanged tables
        self._replaced = asyncio.Event()  # Live lookups wait for new contents only
        self.received = 0

    def put(self, table: ElementTable) -> None:
        self.latest = table
        self.received += 1
        self._changed.set()
        self._replaced.set()

    def receive(self, data: dict) -> None:
        """An `ax.elements` payload: a full table, or `unchanged: true` saying
        the table it names still holds for a newer frame."""
        if data.get("unchanged") is True:
            t, seq, frame = self.latest, data.get("frame_seq"), data.get("frame")
            if (
                t is not None
                and data.get("table") == t.table
                and _int(seq) is not None
                and frame == [t.width, t.height]
            ):
                t.frame_seq = max(t.frame_seq, seq)
                self.received += 1
                self._changed.set()
            return
        self.put(parse_table(data))

    def clear(self) -> None:
        self.latest = None

    def for_frame(self, width: int, height: int) -> ElementTable | None:
        t = self.latest
        return t if t is not None and t.fits(width, height) else None

    async def next_table(self, previous: ElementTable | None) -> ElementTable:
        """Wait for new contents. An `unchanged` update only advances frame_seq."""
        while self.latest is None or self.latest is previous:
            self._replaced.clear()
            await self._replaced.wait()
        return self.latest

    async def wait_for(self, seq: int, width: int, height: int, timeout: float | None = None) -> ElementTable | None:
        """The newest table for this frame size, waiting (bounded) for one
        read at or after frame `seq` when the newest is older. An office app
        with a menu open takes the client over half a second to read: at 0.3 s
        the model saw one turn in twelve with no elements, and guessed where to
        click. Longer when the newest is for another size, as then there is none."""
        loop = asyncio.get_running_loop()
        start = loop.time()
        while True:
            t = self.latest
            if t is not None and t.frame_seq >= seq:
                break
            fits = t is not None and t.fits(width, height)
            left = start + (timeout if timeout is not None else 1.0 if fits else 3.0) - loop.time()
            if left <= 0 or self.received == 0:
                break
            self._changed.clear()
            try:
                async with asyncio.timeout(left):  # not wait_for: see tests/test_no_wait_for.py
                    await self._changed.wait()
            except TimeoutError:
                break
        return self.for_frame(width, height)
