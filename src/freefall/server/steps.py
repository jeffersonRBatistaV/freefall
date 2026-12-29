"""An MCP caller that operates the computer itself (`freefall_do`).

Its lines run one after another, each on the screen as it is by then, and it is
told what the screen says at the end: the whole list the first time, then only
what changed. One model call can so fill a form, turn a page and read the next.
"""

from __future__ import annotations

import asyncio
import re

from ..brain.loop import PAGE_LOAD_S, PAGE_QUIET_S
from ..commands import NAMED, Command, _clean, _unquote, parse_line, quote
from ..elements import OPTIONS, ElementTable, element_name, element_role, named

LOOK = re.compile(r"look$", re.I)
PICTURE = re.compile(r"(picture|screenshot)$", re.I)
BROWSERS = "google chrome|chrome|chromium|microsoft edge|edge|firefox|brave|browser|navegador"
BROWSER = re.compile(rf'open\s+"?({BROWSERS})"?$', re.I)
ADDRESS = re.compile(r'open\s+"?(https?://|www\.)', re.I)
# open "https://..." in Chrome
IN_BROWSER = re.compile(r'(open\s+"[^"]+")\s+(?:in|on|with|en|con)\s+.{3,40}$', re.I)
WAIT_FOR = re.compile(r'wait\s+(?:for\s+|until\s+)?(".+")$', re.I)
WAIT = re.compile(r"wait\s+(\d{1,6})(?:\s*ms)?$", re.I)
CAPTURE = re.compile(r"capture\b", re.I)
PRESSES = re.compile(r"(press|click|double|tap)\b", re.I)
MAX_LINES = 60
APPEAR_S = 1.5  # a control a line names may still be on its way
TEXT_S = 15.0  # wait "text"
QUIET_S = 0.2  # still for this long: the page has answered
ANSWER_S = 0.4  # the most a press waits for what the press before it did
BUSY_S = 1.5  # one that never stops moving is read as it is
LOADED_S = 0.35  # a page just opened that says something new and rests has loaded
FEW = 3  # with fewer controls than this the list says nothing: send the picture
ARRIVE_S = 4.0  # the most a page that says it is still loading is waited for


class Bad(ValueError):
    """A line that cannot run as it is written."""


class Steps:
    def __init__(self, brain, seen: dict):
        """`seen`: what this caller was last given (`table`, `rows`), kept between calls."""
        self.b, self.seen = brain, seen
        self.said: list[str] = []
        self.ran = 0
        self.settled = None  # the last line whose effect was waited for
        self.before: frozenset = frozenset()  # what the screen said before the last lines sent
        self.told = -1  # lines run when the screen was last told
        self.last = ""  # the last line sent
        self.see = False  # a line asked for the picture
        self.patience = APPEAR_S

    async def table(self) -> ElementTable | None:
        f = self.b.ring.newest()
        if f is None or not self.b.elements:
            return None
        return await self.b.elements.wait_for(f.seq, f.width, f.height)

    async def settle(self, most: float = BUSY_S) -> None:
        """Until the screen shows the last line and rests."""
        if self.b._last_dispatch_t == self.settled:
            return
        self.settled = self.b._last_dispatch_t
        if self.b._loading is not None:
            opened, self.b._loading = self.b._loading, None
            await self.loaded(opened)
        await self.b._settle()
        start = self.b.clock.now()
        while (now := self.b.clock.now()) < start + ARRIVE_S and not self.b.killswitch.stopped:
            last = self.b.ring.last_changed_t
            if last is None or now - last >= QUIET_S or now >= start + most:
                t = await self.table()
                if t is None or not t.loading():
                    return
            await asyncio.sleep(0.05)

    async def loaded(self, opened: float) -> None:
        """Until the page opened then is there. One that says something new
        and rests is; the same words again (the page was open already) need
        the longer rest a model's own turn gives them."""
        end = self.b.clock.now() + PAGE_LOAD_S
        while (now := self.b.clock.now()) < end and not self.b.killswitch.stopped:
            last = self.b.ring.last_changed_t
            if last is not None and last > opened:
                if now - last >= PAGE_QUIET_S:
                    return
                if now - last >= LOADED_S and (t := await self.table()):
                    page = t.page()
                    if page and page != self.before and self.b.ring.last_changed_t == last:
                        return
            await asyncio.sleep(0.05)

    async def change(self, most: float) -> None:
        """`wait MS`: until the screen changes and rests, MS at most. After a
        line that did something, its own change counts."""
        if self.b._last_dispatch_t != self.settled:
            return await self.settle(max(BUSY_S, most))
        start = self.b.clock.now()
        await self.b.ring.wait_for(lambda f: self.b.killswitch.stopped or (f.changed and f.t > start), most)
        await self.settle()

    async def answer(self) -> None:
        """Between two presses, as a person would wait: the second may mean
        what the first one brings (a row, then Delete)."""
        if not PRESSES.match(self.last) or self.b._last_dispatch_t == self.settled:
            return
        t = self.b._last_dispatch_t
        await self.b.ring.wait_for(lambda f: self.b.killswitch.stopped or (f.changed and f.t > t), ANSWER_S)
        end = self.b.clock.now() + ANSWER_S
        while (now := self.b.clock.now()) < end and now - (self.b.ring.last_changed_t or 0) < QUIET_S / 2:
            await asyncio.sleep(0.03)

    async def appear(self, find, most: float):
        """What `find(table)` gives once it gives something, or None in the end."""
        end = self.b.clock.now() + most
        while True:
            t = await self.table()
            got = find(t) if t is not None else None
            if got or self.b.clock.now() >= end or self.b.killswitch.stopped:
                return t, got
            await asyncio.sleep(0.1)

    async def by_name(self, m) -> str:
        """The line with the number of the control it names."""
        verb, role, name, text = (m[1], m[2], m[3], m[4]) if m[1] else (m[5], m[6], m[7], m[8])
        name = _unquote(name)
        verb = verb.lower()
        if verb in ("press", "click"):
            if opened := self.option(self.last, name):
                return opened
            await self.answer()
        find = lambda t: named(t, name, role, write=verb == "type")  # noqa: E731
        f = self.b.ring.newest()
        keys = parse_line(f"press {name}", width=f.width, height=f.height) if verb == "press" and not role else None
        keys = keys if isinstance(keys, Command) and keys.verb == "press" else None
        t, got = await self.appear(find, 0)
        if not got and not keys:  # the line before may bring it
            await self.settle()
            t, got = await self.appear(find, self.patience)
        if not got:
            if keys:
                return keys.raw  # press "Enter": a key in quotes
            raise Bad(f"nothing {'to write in' if verb == 'type' else 'on screen'} is called {quote(name)}")
        if len(got) > 1:
            which = " ".join(f"#{n}" for n in got[:8])
            raise Bad(f"{len(got)} controls are called {quote(name)}: {which}. Use the number")
        line = f"{verb} #{got[0]}" + (f" {text}" if text else "")
        if verb in ("press", "click"):  # called so because the list holds it
            self.seen["table"] = t
            line = self.option(line, name) or line
        if t.get(got[0]).get("enabled") is False:  # until the page has taken the lines before
            await self.settle()
            t, _ = await self.appear(lambda t: (t.get(got[0]) or {}).get("enabled") is not False, APPEAR_S)
        self.seen["table"] = t
        self.check(line)
        return line

    def option(self, line: str, name: str) -> str | None:
        """press #4 (a web page's list), press "Chile": the list is not drawn
        in the page, its option is chosen by writing it."""
        last = re.match(r"(?:press|click) #(\d+)$", line)
        el = (self.seen.get("table") and last and self.seen["table"].get(int(last[1]))) or {}
        options = (el.get("label") or "").removeprefix(OPTIONS).split(" | ") if element_role(el) == "combobox" else []
        return f"type #{last[1]} {quote(name)}" if name.casefold() in (x.casefold() for x in options) else None

    async def run(self, lines: list[str]) -> None:
        """Every line, or up to the first that fails: those after it were planned on it."""
        todo = [_clean(x) for x in lines]
        todo = [IN_BROWSER.sub(r"\1", x) if ADDRESS.match(x) else x for x in todo]
        if len(todo) > MAX_LINES:
            raise ValueError(f"at most {MAX_LINES} lines a call")
        batch: list[str] = []
        try:
            for i, line in enumerate(todo):
                if PICTURE.match(line) or BROWSER.match(line) and i + 1 < len(todo) and ADDRESS.match(todo[i + 1]):
                    # An address opens in the user's browser, whichever it is.
                    await self.send(batch)
                    self.see = self.see or bool(PICTURE.match(line))
                    self.ran += 1
                    continue
                if CAPTURE.match(line):  # of what the lines before it brought
                    self.check(line)
                    await self.send(batch)
                    await self.settle()
                    await self.send([line])
                    continue
                special = LOOK.match(line) or WAIT_FOR.match(line) or WAIT.match(line) or NAMED.match(line)
                if not special:
                    try:
                        self.check(line)
                    except Bad:
                        before, _ = bool(batch), await self.send(batch)
                        if not before or "#" not in line:
                            raise
                        # The lines before it may enable it, or bring it up.
                        await self.settle()
                        self.seen["table"] = await self.table()
                        self.check(line)
                    if PRESSES.match(line) and batch and PRESSES.match(batch[-1]):
                        await self.send(batch)
                        await self.answer()
                    batch.append(line)
                    continue
                await self.send(batch)
                if special.re is LOOK:
                    await self.look(f"Line {i + 1}, look:")
                elif special.re is WAIT:
                    await self.change(int(special[1]) / 1000)
                elif special.re is WAIT_FOR:
                    text = _unquote(special[1]).casefold()
                    await self.settle()
                    said = lambda t, text=text: any(text in x.casefold() for x, _ in t.rows())  # noqa: E731
                    _, there = await self.appear(said, TEXT_S)
                    if not there:
                        raise Bad(f"{special[1]} did not show in {TEXT_S:.0f} s")
                else:
                    batch.append(await self.by_name(special))
                    await self.send(batch)
                    continue
                self.ran += 1
            await self.send(batch)
        except Bad as e:
            where = f"`{todo[self.ran]}`: " if self.ran < len(todo) else ""
            self.said.append(f"Stopped at line {self.ran + 1} of {len(todo)}, {where}{e}")
            if hints := [x for x in self.b.feedback if " did not run " in x]:
                self.said[-1] = f"Stopped at line {self.ran + 1} of {len(todo)}: {hints[-1]}"
        else:
            self.said.append(f"ok, all {len(todo)} lines ran" if len(todo) != 1 else "ok")
            await self.settle()
            self.said += self.b.feedback

    def check(self, line: str) -> None:
        """A line nobody could run is told before those ahead of it are sent."""
        f, t = self.b.ring.newest(), self.seen.get("table")
        why_not(line, f.width, f.height, t)

    async def send(self, batch: list[str]) -> None:
        if not batch:
            return
        lines, again, self.last = list(batch), True, batch[-1]
        batch.clear()
        if any(re.match(r"open\b", x, re.I) for x in lines) and (t := await self.table()):
            self.before = t.page()
        while lines:
            before = len(self.b.confirmed)
            try:
                await self.b.raw(lines, shown=self.seen.get("table"), fill=True)
            except ValueError as e:
                raise Bad(str(e)) from None
            results = self.b.confirmed[before:]
            for r in results:
                if not re.search(r"\(ok[^()]*\)$", r):
                    break
                self.ran += 1
                lines.pop(0)
            else:
                if lines:
                    raise Bad("it was not run")
                return
            # The control moved or was drawn again meanwhile: once more, where
            # it is now, if its number is still that control's.
            was, n = self.seen.get("table"), re.match(r"\w+ #(\d+)", lines[0])
            if not (again and was and n and "stale_target" in r and self.b.only_refused()):
                raise Bad(f"it did not run: {r}")
            again = False
            await self.settle()
            now = await self.table()
            a, b = (t.get(int(n[1])) if t else None for t in (was, now))
            if not a or not b or (element_role(a), element_name(a)) != (element_role(b), element_name(b)):
                raise Bad(f"#{n[1]} is no longer there")
            self.seen["table"] = now
            self.check(lines[0])

    async def look(self, title: str, whole: bool = False) -> ElementTable | None:
        """Tell what the screen says by now."""
        await self.settle()
        table = await self.table()
        if whole or self.told != self.ran or not self.said:
            self.tell(table, title, whole)
        self.told = self.ran + 1  # a look is a line too
        return table

    def tell(self, table: ElementTable | None, title: str, whole: bool = False) -> None:
        """What the screen says: all of it, or what is new since the last time."""
        rows = table.rows() if table else []
        was, had = ([], set()) if whole else self.seen.get("rows", ([], set()))
        now = [text for text, _ in rows], {n for _, numbers in rows for n in numbers}
        self.seen.update(table=table, rows=now)
        new = [x for x in now[0] if x not in was]
        if not was:
            self.said += [title, *now[0]]
            return
        if len(new) * 2 > len(now[0]):  # another page: what stays the same inside it is told again
            first, *_, last = [i for i, x in enumerate([*now[0]]) if x in new] * 2
            self.said += [f"{title} another page, the bars around it as before", *now[0][first : last + 1]]
            return
        gone = [f"#{n}" for n in sorted(had - now[1])]
        gone += [quote(x[:80]) for x in was if x not in now[0] and "#" not in x][:3]
        if not new and not gone:
            self.said.append(f"{title} nothing changed")
            return
        self.said = [x for x in self.said if not x.startswith("No visible screen change")]  # there was one
        self.said += [f"{title} new or changed, the rest as before", *new]
        if gone:
            self.said.append("gone: " + " ".join(gone))


def why_not(line: str, width: int, height: int, table) -> None:
    """Raise Bad, saying why, for a line that does not parse."""
    if "\n" in line or "\r" in line:
        raise Bad("one command a line")
    got = parse_line(line, width=width, height=height, elements=table)
    if isinstance(got, Command):
        return
    if re.match(r"(click|press|type|focus)\s+\d+(\s+\"|$)", line, re.I):
        raise Bad("a control is written with its #: press #12")
    raise Bad(getattr(got, "reason", None) or "not a command")
