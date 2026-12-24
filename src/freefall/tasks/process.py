"""The same work over many rows, taught once: `process`, `process end`, `repeat`.

The planner does the first row with its ordinary lines. Freefall keeps those
steps with the row's values taken out, and `repeat` runs them with the values
of another row: no model call, so a hundred rows cost what one does. Every
step still goes through the gate like any line the planner writes.

What the window showed after the first row and not before is the proof: a row
is done when the window shows its values in the same way.

Kept steps hold names of controls and marks where the values go, never the
values of a row, and nothing typed into a password field.
"""

from __future__ import annotations

import json
import re
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path

from ..commands import Command, _unquote, element_name, quote
from ..elements import SECURE_ROLES

MAX_STEPS = 80
MAX_VALUES = 30
MARK, END = "\ue000", "\ue001"  # around the number of a value
_MARKED = re.compile(f"{MARK}(\\d+){END}")
_NUMBER = re.compile(r"\d[\d.,:/]*")
TICKS = frozenset({"checkbox", "radiobutton", "radio button", "check box", "toggle button"})
# A field is "field" on Windows, "entry" on Linux.
_TEXT = frozenset({"field", "entry", "textfield", "textarea", "searchfield"})
_FIELDS = _TEXT | {"combobox", "popupbutton"}
_ARROWS = re.compile(r"press (?:down|up|return|enter|home|end|tab)")
NAME = "process.json"


class ProcessError(Exception):
    pass


def role(el: dict) -> str:
    return str(el.get("role", "")).removeprefix("AX").lower()


def _bounded(value: str) -> str:
    return rf"(?<!\w){re.escape(value)}(?!\w)"


def mark(text: str, values: list[str]) -> str:
    """`text` with the values of the row taken out."""
    for i, v in enumerate(values):
        if text.strip() == v:
            return text.replace(v, f"{MARK}{i}{END}")
    # One letter or digit inside a longer text is seldom the value.
    long = sorted((v for v in values if len(v) > 1), key=len, reverse=True)
    if not long:
        return text
    return re.sub("|".join(map(_bounded, long)), lambda m: f"{MARK}{values.index(m[0])}{END}", text)


def fill(text: str, values: list[str]) -> str:
    return _MARKED.sub(lambda m: values[int(m[1])], text)


def shows(value: str, lines) -> bool:
    return any(re.search(_bounded(value), x, re.I) for x in lines)


def step_of(cmd: Command, el: dict | None, elements: dict) -> dict | None:
    """A line that ran, as a step to do again; None when it cannot be."""
    v = cmd.verb
    if v == "type":  # into the field with the focus
        return {"do": "line", "line": f"type {quote(cmd.args['text'])}"}
    if v in ("wait", "press", "open", "scroll"):
        return {"do": "line", "line": cmd.as_written}
    if v == "click" and not (cmd.args.get("button", "left") == "left" and cmd.args.get("count", 1) == 1):
        return None
    do = {"el_press": "press", "click": "press", "el_focus": "focus", "el_type": "type"}.get(v)
    if do is None or not isinstance(el, dict) or not element_name(el) or el.get("role") in SECURE_ROLES:
        return None
    name = element_name(el)
    same = [e for e in elements.values() if e.get("role") == el.get("role") and element_name(e) == name]
    step = dict(do=do, role=el.get("role", ""), label=name, nth=next((i for i, e in enumerate(same) if e is el or e == el), 0), of=max(len(same), 1))
    if do == "type":
        step["text"] = cmd.args["text"]
    if role(el) in TICKS:
        step["was"] = str(el.get("value") or "")
    return step


def new_lines(before: str, after: str) -> list[str]:
    left = Counter(before.splitlines())
    out = []
    for x in after.splitlines():
        if left[x] > 0:
            left[x] -= 1
        elif x.strip():
            out.append(x)
    return out


@dataclass
class Process:
    name: str
    fields: list[str]
    steps: list[dict]
    proof: dict  # {"at": step it is taken before, "values": [...], "lines": [...]}

    def line(self) -> str:
        return f"repeat {quote(self.name)} " + " ".join(quote(f) for f in self.fields)

    def confirmed(self, before: str, after: str, values: list[str]) -> bool | None:
        """Whether the window shows this row's result; None: the first row
        showed nothing to compare with."""
        new = new_lines(before, after)
        if self.proof["values"]:
            return all(shows(values[i], new) for i in self.proof["values"])
        if self.proof["lines"]:
            now = {_NUMBER.sub("#", x) for x in after.splitlines()}
            return all(x in now for x in self.proof["lines"])
        return None

    def payload(self) -> str:
        return json.dumps(dict(name=self.name, fields=self.fields, steps=self.steps, proof=self.proof), ensure_ascii=False)

    @classmethod
    def read(cls, path: Path) -> Process | None:
        try:
            d = json.loads(path.read_text("utf-8"))
            p = cls(str(d["name"]), [str(f) for f in d["fields"]], list(d["steps"]), dict(d["proof"]))
            if not (0 < len(p.steps) <= MAX_STEPS and 0 < len(p.fields) <= MAX_VALUES):
                return None
            for s in p.steps:
                if s["do"] not in ("press", "focus", "type", "line") or any(int(i) >= len(p.fields) for i in _MARKED.findall(json.dumps(s, ensure_ascii=False))):
                    return None
            if any(i >= len(p.fields) for i in p.proof["values"]) or not isinstance(p.proof["lines"], list):
                return None
            return p
        except (OSError, ValueError, KeyError, TypeError):
            return None

    def describe(self) -> str:
        """The steps in words, for the skill the user can read and delete."""
        named = lambda text: _MARKED.sub(lambda m: f"<{self.fields[int(m[1])]}>", text)
        rows = []
        for n, s in enumerate(self.steps, 1):
            what = named(s["line"]) if s["do"] == "line" else f'{s["do"]} {s["role"]} {quote(named(s["label"]))}'
            rows.append(f"{n}. {what}" + (f' {quote(named(s["text"]))}' if s["do"] == "type" else ""))
        return f"With other data write {self.line()}\n" + "\n".join(rows)


@dataclass
class Teaching:
    """The first row, while the planner does it."""

    name: str
    values: list[str]
    before: str
    steps: list[dict] = field(default_factory=list)
    fields: dict[int, str] = field(default_factory=dict)
    broken: str = ""  # why these steps cannot be done again
    at: int = 0

    def __post_init__(self) -> None:
        if len(set(self.values)) != len(self.values):
            raise ProcessError("two values of the first row are the same, so they cannot be told apart: start with a row where they differ")

    def looked(self, text: str) -> None:
        """The window just before a step that saves or sends."""
        self.before, self.at = text, len(self.steps)

    def saw(self, cmd: Command, el: dict | None, elements: dict) -> None:
        """A step of the first row ran."""
        if self.broken:
            return
        if len(self.steps) >= MAX_STEPS:
            self.broken = f"it took more than {MAX_STEPS} steps"
            return
        step = step_of(cmd, el, elements)
        if step is None:
            self.broken = f"{cmd.verb.removeprefix('el_')} was not on a control with a name; use #N lines"
            return
        name = step.get("label", "")
        for k in ("line", "label", "text"):
            if k in step:
                step[k] = mark(step[k], self.values)
        for i in _MARKED.findall(step.get("text", "")):
            self.fields.setdefault(int(i), name[:60])
        # An option goes by the name of the list it was chosen in.
        if self.steps and self.steps[-1].get("label") and role(self.steps[-1]) in ("combobox", "popupbutton"):
            for i in _MARKED.findall(step.get("label", "")):
                self.fields.setdefault(int(i), self.steps[-1]["label"][:60])
        self.steps.append(step)

    def finish(self, after: str) -> Process:
        if self.broken:
            raise ProcessError(self.broken)
        if not self.steps:
            raise ProcessError("no step ran between process and process end")
        used = {int(i) for i in _MARKED.findall(json.dumps(self.steps, ensure_ascii=False))}
        if unused := [v for i, v in enumerate(self.values) if i not in used]:
            raise ProcessError(
                "these values were never typed or chosen as written: " + ", ".join(map(quote, unused)) + ". Give each value exactly as you type or choose it"
            )
        proof = proof_of(self.at, self.values, self.before, after)
        names, taken = [], Counter()
        for i in range(len(self.values)):
            name = self.fields.get(i) or f"value {i + 1}"
            taken[name] += 1
            names.append(name if taken[name] == 1 else f"{name} {taken[name]}")
        return Process(self.name, names, self.steps, proof)


@dataclass
class ByHand:
    """The lines of a run as they go by, to notice the same steps done twice
    with other data. A model told of `process` still did eight rows by hand
    (live: 150 thousand tokens), so nobody has to remember it."""

    steps: list[dict | None] = field(default_factory=list)
    ends: list[int] = field(default_factory=list)  # after each step that saves
    before: str = ""  # the window before the last of them
    now: dict = field(default_factory=dict)  # the elements just before it
    twice: tuple[list[dict], list[dict]] | None = None

    def saw(self, step: dict | None, saves: bool) -> None:
        if step and step["do"] == "line" and step["line"].startswith(("wait", "scroll")):
            return
        self.steps.append(step)
        self.twice = None
        if not saves:
            return
        last = self.ends[-1] if self.ends else 0
        self.steps[last:] = tidy(self.steps[last:], self.now)
        self.ends.append(len(self.steps))
        if len(self.ends) < 2:
            return
        start = self.ends[-2]
        size = len(self.steps) - start
        one, two = self.steps[max(start - size, 0) : start], self.steps[start:]
        if None in one or None in two:
            return
        # The fields of a form may be filled in another order.
        by = {_key(s): s for s in one}
        if len(by) == size and _key(one[-1]) == _key(two[-1]) and set(by) == set(map(_key, two)):
            one = [by[_key(s)] for s in two]
        if len(one) == size <= MAX_STEPS and all(map(_alike, one, two)) and any(map(_differ, one, two)):
            self.twice = one, two

    def learn(self, after: str) -> tuple[Process, list[list[str]]] | None:
        """The process and the two rows it was seen in. Every text typed is
        data, and so is a name that was another one the second time."""
        if self.twice is None:
            return None
        (one, two), self.twice = self.twice, None
        rows, steps, names = ([], []), [], []
        for a, b in zip(one, two):
            step = dict(b)
            for k in ("text", "label", "line"):
                if k not in b or (k != "text" and a[k] == b[k]):
                    continue
                rows[0].append(a[k])
                rows[1].append(b[k])
                names.append(b["label"][:60] if k == "text" else "text" if k == "line" else f"which {role(b)}")
                step[k] = f"{MARK}{len(names) - 1}{END}"
                if k == "line":  # only typed text differs (_alike)
                    for r in rows:
                        r[-1] = _unquote(r[-1].removeprefix("type "))
                    step[k] = f'type "{step[k]}"'
            steps.append(step)
        if len(names) > MAX_VALUES or not all(all(r) for r in rows):
            return None
        fields = [n if names.count(n) == 1 else f"{n} {names[: i + 1].count(n)}" for i, n in enumerate(names)]
        first = steps[0]
        name = first["label"] if first["do"] == "press" and MARK not in first["label"] else two[-1]["label"]
        return Process(name[:60], fields, steps, proof_of(len(steps) - 1, rows[1], self.before, after)), list(rows)


def _key(s: dict) -> tuple:
    return (s["do"], s["line"] if s["do"] == "line" else (s["role"], s["label"]))


def tidy(steps: list[dict | None], now: dict) -> list[dict | None]:
    """The same form filled in other ways, told in one: a click on a field and
    then text is text into that field, and a drop-down opened and gone through
    with the arrows, or with a press on the option, is the value it ended on."""
    out: list[dict | None] = []
    values = {(el.get("role"), element_name(el)): str(el.get("value") or "") for el in now.values()}
    i = 0
    while i < len(steps):
        s, rest = steps[i], steps[i + 1 :]
        i += 1
        if s is None or s["do"] not in ("press", "focus"):
            out.append(s)
            continue
        kind, after = role(s), rest[0] if rest else None
        typed = after and after["do"] == "line" and after["line"].startswith('type "')
        if typed and kind in _FIELDS:
            out.append({**s, "do": "type", "text": _unquote(after["line"].removeprefix("type "))})
            i += 1
            continue
        if kind in ("combobox", "popupbutton"):
            keys = 0
            while keys < len(rest) and rest[keys] and rest[keys]["do"] == "line" and _ARROWS.fullmatch(rest[keys]["line"]):
                keys += 1
            value = values.get((s["role"], s["label"]), "")
            if keys and value:
                out.append({**s, "do": "type", "text": value})
                i += keys
                continue
            if after and after["do"] == "press" and role(after) in ("row", "listitem", "menuitem", "option"):
                out.append({**s, "do": "type", "text": after["label"]})
                i += 1
                continue
        out.append(s)
    return out


def _alike(a: dict | None, b: dict | None) -> bool:
    if a is None or b is None or a["do"] != b["do"]:
        return False
    if a["do"] == "line":
        return a["line"] == b["line"] or (a["line"].startswith('type "') and b["line"].startswith('type "'))
    if a["do"] == "type" and a["label"] != b["label"]:
        return False
    return a["role"] == b["role"] and (a["nth"], a["of"]) == (b["nth"], b["of"])


def _differ(a: dict, b: dict) -> bool:
    return any(a.get(k) != b.get(k) for k in ("text", "label", "line"))


def proof_of(at: int, values: list[str], before: str, after: str) -> dict:
    new = new_lines(before, after)
    seen = [i for i, v in enumerate(values) if shows(v, new)]
    # Only when no value shows: a line kept word for word must not hold one.
    lines = [] if seen else [x for x in dict.fromkeys(_NUMBER.sub("#", x) for x in new) if len(x) <= 160][:4]
    return dict(at=at, values=seen, lines=lines)


def find(step: dict, values: list[str], elements: dict) -> tuple[int, dict] | None:
    """The one control of the table a step means, or None."""
    label = fill(step["label"], values)
    same = [(n, el) for n, el in elements.items() if el.get("role") == step["role"] and element_name(el) == label]
    # Another number of controls with this name than the first time: which one
    # it was cannot be told by its place.
    if len(same) != step["of"] or same[step["nth"]][1].get("enabled") is False:
        return None
    return same[step["nth"]]


_ADDRESS = re.compile(r"address|direcci[oó]n|omnibox", re.I)
_URLISH = re.compile(r"\S+[.:/]\S+")
ENTER = "press enter"


class Shown:
    """A row the user does while Freefall watches. What they typed is read from
    the fields, once it is there: of the keys only Enter is known, and a password
    field tells no value. What they pressed comes from the client."""

    def __init__(self) -> None:
        self.values: dict[tuple, str] = {}
        self.steps: list[dict] = []
        self.at, self.before, self.text = 0, "", ""
        self.form: dict[tuple, str] = {}  # what was filled in when Enter was pressed
        self.kept = (0, "")  # at and before, should that Enter not have sent it
        self.unsure = ""
        self.had: dict[tuple, str] = {}  # fields that held something when first seen

    def look(self, elements: dict) -> None:
        now = {}
        for el in elements.values():
            name, kind = element_name(el), role(el)
            if not name or (kind not in _FIELDS and kind not in TICKS) or el.get("role") in SECURE_ROLES:
                continue
            value = str(el.get("value") or "")
            if _ADDRESS.search(name) and _URLISH.fullmatch(value):
                continue  # where the browser is, not something typed
            now.setdefault((el["role"], name), (el, value))
        for key, (el, value) in now.items():
            old = self.values.get(key)
            if old is None and value and self.steps and role(el) in _TEXT:
                self.had[key] = value
            if old is not None and value != old and (value or kind_of(key) in TICKS):
                if old and self.form.get(key) == old:
                    self._not_sent()  # still filling it in: a new line, or a choice of a list
                self._changed(el, old, value, elements)
        # A field that went away starts again when it comes back.
        self.values = {k: v for k, (_, v) in now.items()}

    def _changed(self, el: dict, old: str, value: str, elements: dict) -> None:
        self.had.pop((el["role"], element_name(el)), None)
        tick = role(el) in TICKS
        i = next((i for i, s in enumerate(self.steps) if i >= self.at and s.get("role") == el["role"] and s["do"] != "focus" and s["label"] == element_name(el)), None)
        if tick:
            if i is not None:
                del self.steps[i]  # pressed again: as it was
                return
            self.steps.append(step_of(Command("el_press", {"element": el}, "", 0), {**el, "value": old}, elements))
            return
        # The option of a drop-down is told by the value it left.
        if self.steps and self.steps[-1]["do"] == "press" and self.steps[-1].get("label") == value:
            self.steps.pop()
        if i is not None and i < len(self.steps):
            self.steps[i]["text"] = value
        else:
            self.steps.append(step_of(Command("el_type", {"element": el, "text": value}, "", 0), el, elements))

    def _not_sent(self) -> None:
        if self.form:
            del self.steps[self.at - 1 : self.at + 1]
            (self.at, self.before), self.form = self.kept, {}

    def entered(self, elements: dict) -> None:
        """Enter: it sends what was filled in. The page may be gone already."""
        self.look(elements)
        if not self.steps or self.steps[-1].get("line") == ENTER:
            return  # before the row began, or the key held down
        filled = [s for s in self.steps[self.at :] if s["do"] == "type"]
        last = next((s for s in reversed(filled) if role(s) in _TEXT), None)
        if last is None:
            self.unsure = "Enter was pressed where no field had been filled in: press that button with the mouse"
            return
        self.kept, self.before = (self.at, self.before), self.text
        self.form = {(s["role"], s["label"]): s["text"] for s in filled}
        self.steps.append({k: last[k] for k in ("role", "label", "nth", "of")} | {"do": "focus"})
        self.at = len(self.steps)
        self.steps.append({"do": "line", "line": ENTER})

    def pressed(self, el: dict, elements: dict) -> None:
        self.look(elements)
        # Enter that closed a drop-down, and the form is still there.
        if self.form and self.at > 1 and role(self.steps[self.at - 2]) == "combobox" and all(self.values.get(k) == v for k, v in self.form.items()):
            self._not_sent()
        if role(el) in _FIELDS or role(el) in TICKS or not element_name(el) or len(self.steps) >= MAX_STEPS:
            return
        self.at, self.before, self.form = len(self.steps), self.text, {}
        self.steps.append(step_of(Command("el_press", {"element": el}, "", 0), el, elements))

    def finish(self, name: str, after: str) -> tuple[Process, list[str]]:
        if self.unsure:
            raise ProcessError(self.unsure)
        steps, values, names = [], [], []
        for s in self.steps:
            s = dict(s)
            if s["do"] == "type":
                values.append(s["text"])
                names.append(s["label"][:60])
                s["text"] = f"{MARK}{len(values) - 1}{END}"
            steps.append(s)
        if not any(s["do"] == "press" or s.get("line") == ENTER for s in steps):
            raise ProcessError("no button of this window was pressed with the mouse, nor Enter")
        if any(s["do"] == "type" for s in steps[self.at + 1 :]):
            raise ProcessError("the last fields were filled in but not sent: show it again up to where it is saved")
        if not 0 < len(values) <= MAX_VALUES:
            raise ProcessError("nothing was typed or chosen in a field that has a name")
        fields = [n if names.count(n) == 1 else f"{n} {names[: i + 1].count(n)}" for i, n in enumerate(names)]
        return Process(name, fields, steps, proof_of(self.at, values, self.before, after)), values


def kind_of(key: tuple) -> str:
    return role({"role": key[0]})
