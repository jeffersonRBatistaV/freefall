"""Changing a made file in place, and running a made page before it is shown."""

import asyncio

from freefall import files
from freefall.types import Frame

OLD = "<p>one</p>\n<p>two</p>\n<p>two</p>\n"


def block(was, now):
    return f"@@OLD\n{was}\n@@NEW\n{now}\n@@END"


def test_blocks_change_only_what_they_name():
    assert files.changed(OLD, block("<p>one</p>", "<p>1</p>\n<p>1b</p>")) == OLD.replace("<p>one</p>", "<p>1</p>\n<p>1b</p>")
    assert files.changed(OLD, block("<p>one</p>\n", "")) is not None
    assert files.changed(OLD, "<h1>whole</h1>\n") == "<h1>whole</h1>\n"


def test_a_block_that_does_not_fit_is_refused():
    assert files.changed(OLD, block("<p>two</p>", "x")) is None, "twice in the file"
    assert files.changed(OLD, block("<p>six</p>", "x")) is None
    assert files.changed(OLD, "@@OLD\ncut off") is None


class Provider:
    def __init__(self, *replies):
        self.replies, self.asked, self.images = list(replies), [], []

    async def stream(self, messages, *, images=(), max_tokens=0):
        self.asked.append(messages[-1].content)
        self.images.append(len(images))
        yield self.replies.pop(0)


def shot(n):
    return Frame(jpeg=bytes([n]), width=1, height=1, t=0.0)


def test_errors_found_by_running_the_page_are_fixed_once(tmp_path):
    p = Provider("<p>bad</p>\n", block("bad", "good"))
    maker = files.FileMaker(p, tmp_path)
    maker.check = lambda path: ["x is not defined"] if "bad" in path.read_text() else []
    path, _ = asyncio.run(maker.make("a.html", "an app", "copy it", [], [shot(1), shot(2)]))
    assert path.read_text() == "<p>good</p>\n" and not maker.problems
    assert "x is not defined" in p.asked[1] and p.images == [2, 0]


def test_a_block_that_misses_asks_for_the_whole_file(tmp_path):
    p = Provider("<p>a</p>\n", block("nothing like it", "b"), "<p>b</p>\n")
    maker = files.FileMaker(p, tmp_path)
    maker.check = lambda path: []
    asyncio.run(maker.make("a.html", "x", "t", [], []))
    path, _ = asyncio.run(maker.make("a.html", "make it b", "t", [], []))
    assert path.read_text() == "<p>b</p>\n" and len(p.asked) == 3


def test_only_pages_and_code_get_every_picture(tmp_path):
    p = Provider("a;b\n")
    asyncio.run(files.FileMaker(p, tmp_path).make("a.csv", "x", "t", [], [shot(1), shot(2)]))
    assert p.images == [1]


def test_the_writer_sees_every_screen_that_was_noted(tmp_path):
    from types import SimpleNamespace

    from freefall.brain.loop import Brain

    got = []

    async def make(name, what, task, notes, pictures):
        got.extend(p.jpeg for p in pictures)
        return tmp_path / name, 1

    tasks = SimpleNamespace(active=lambda: None)
    b = Brain.__new__(Brain)
    vars(b).update(
        files=SimpleNamespace(make=make, problems=["x is not defined"]), cfg=SimpleNamespace(dry_run=False), tasks=tasks,
        note_task_id=None, ring=SimpleNamespace(newest=lambda: shot(3)), _noted=[shot(1), shot(2), shot(3)], task="t",
        killswitch=SimpleNamespace(stopped=False), clock=SimpleNamespace(now=lambda: 0.0), confirmed=[], feedback=[],
        print=lambda *a: None, _log=lambda *a, **k: None, _finish_timing=lambda t: None,
    )  # fmt: skip
    cmd = SimpleNamespace(args={"name": "a.html", "text": "x"})
    asyncio.run(b._file(cmd, SimpleNamespace(extra={}), shot(3)))
    assert got == [b"\x01", b"\x02", b"\x03"]
    assert "Running it still shows: x is not defined" in b.feedback[0]
