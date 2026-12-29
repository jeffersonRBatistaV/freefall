"""`capture "Inbox"` keeps what is on screen as a picture of the user's, and
`failed "why"` ends a task as not done."""

import asyncio
from io import BytesIO

import pytest
from brain_host import as_brain_host
from mcp.shared.memory import create_connected_server_and_client_session as connect
from PIL import Image
from test_elements import FIELD, SEARCH, client, send, until
from test_mcp_do import answer, do, shows, texts

from freefall.commands import NORM1000, Command, LineParser, parse_line
from freefall.files import FileError
from freefall.folders import Captures
from freefall.mcp import build
from freefall.providers.fake import FakeProvider


@pytest.fixture
def home(tmp_path):
    (tmp_path / "Pictures").mkdir()
    return tmp_path


def names(home):
    return sorted(p.name for p in (home / "Pictures").rglob("*.png"))


def test_the_lines():
    p = lambda x: parse_line(x, width=100, height=80)  # noqa: E731
    assert p('capture "My tasks"').args == {"name": "My tasks"}
    assert p('capture "Chart" 10 20 50 40').args == dict(name="Chart", x=10, y=20, w=50, h=40)
    for wrong in ('capture "Chart" 10 20 2 2', 'capture "Chart" 200 20 50 40', 'capture "Chart" 10', 'capture " "', 'failed ""'):
        assert not isinstance(p(wrong), Command), wrong
    assert p('failed "It asks to sign in"').args == {"text": "It asks to sign in"}
    assert p("failed to load the page") is None and p("Capture the screen") is None


def test_a_part_given_on_the_grid_is_of_the_picture():
    whole, part = LineParser(width=200, height=100, space=NORM1000).feed('capture "A"\ncapture "B" 500 500 250 500\n')
    assert "x" not in whole.args
    assert part.args == dict(name="B", x=100, y=50, w=50, h=50) and part.raw == 'capture "B" 100 50 50 50'


def test_nothing_is_written_over_and_names_stay_inside(home):
    c = Captures(str(home), now=lambda: 1_800_000_000)
    a, same = c.save("Tasks", b"1")
    assert a.read_bytes() == b"1" and same == ""
    b, same = c.save("Tasks.png", b"1")
    assert b.name == "Tasks (2).png" and same == "Tasks.png"
    d, _ = c.save("../../All / done?", b"2")
    assert d.parent == a.parent and a.read_bytes() == b"1"
    other = Captures(str(home), now=lambda: 1_800_000_000)
    assert other.save("Tasks", b"3")[0].parent != a.parent
    for wrong in ("...", "con", "///"):
        with pytest.raises(FileError):
            c.save(wrong, b"4")


def test_no_window_to_look_at_is_said_in_words(monkeypatch):
    async def run():
        async with client() as (ws, s), connect(build(s)) as c:
            async def none(timeout=5):
                return None

            monkeypatch.setattr(s.ring, "wait_first", none)
            assert "no window to look at yet: FixtureApp" in texts(await do(c, "look"))[0]

    asyncio.run(run())


def test_the_black_around_the_one_app_is_left_out():
    img = Image.new("RGB", (100, 60))
    img.paste((240, 240, 240), (10, 5, 70, 45))
    out = BytesIO()
    img.save(out, "PNG")
    assert Image.open(BytesIO(Captures.windows(out.getvalue()))).size == (60, 40)
    empty = BytesIO()
    Image.new("RGB", (9, 9)).save(empty, "PNG")
    assert Captures.windows(empty.getvalue()) == empty.getvalue()


def test_a_rest_begins_a_folder_and_there_is_a_limit(home):
    t = [1_800_000_000]
    c = Captures(str(home), now=lambda: t[0])
    first = c.save("A", b"1")[0].parent
    t[0] += c.REST_S + 60
    assert c.save("A", b"1")[0].parent != first
    c.n = c.MOST
    with pytest.raises(FileError):
        c.save("B", b"1")


def test_it_is_of_the_screen_the_line_before_brought(home):
    async def run():
        async with client() as (ws, s), connect(build(s)) as c:
            s.cfg.folders_home = str(home)
            await shows(ws, FIELD, SEARCH)
            work = do(c, 'capture "Before"', 'press "Search"', 'capture "After"', 'capture "Part" 0 0 20 10')
            await answer(ws)
            await shows(ws, FIELD, SEARCH, name="t2", seq=18)
            said = texts(await work)[0]
            assert said.startswith("ok, all 4 lines ran") and "After.png" in said
            assert names(home) == ["After.png", "Before.png", "Part.png"]
            files = {p.name: Image.open(BytesIO(p.read_bytes())) for p in (home / "Pictures").rglob("*.png")}
            assert files["Part.png"].size == (20, 10)
            assert files["Before.png"].tobytes() != files["After.png"].tobytes()

    asyncio.run(run())


def test_without_the_control_nothing_is_saved_and_the_same_screen_is_told(home):
    async def run():
        async with client() as (ws, s), connect(build(s)) as c:
            s.cfg.folders_home = str(home)
            await shows(ws, FIELD, SEARCH)
            assert "Stopped at line 1" in texts(await do(c, 'press "Export"', 'capture "Export"'))[0]
            assert names(home) == []
            assert "very same picture as One.png" in texts(await do(c, 'capture "One"', 'capture "Two"'))[0]
            s.cfg.folders_home = ""
            assert "cannot be saved in this session" in texts(await do(c, 'capture "Three"'))[0]

    asyncio.run(run())


@pytest.mark.parametrize("last, state", [('failed "No report to export"', "stopped"), ('done "ok"', "done")])
def test_the_agent_saves_one_and_a_task_that_failed_is_not_done(home, monkeypatch, last, state):
    planner = FakeProvider(script=['capture "Now"\n', last + "\n"])
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: planner)
    as_brain_host(monkeypatch, "windows")

    async def run():
        async with client(decider="fake", platform="windows") as (ws, s):
            s.cfg.folders_home = str(home)
            learned = []
            s.learn = lambda b, t, status: learned.append(status)
            await shows(ws, FIELD, SEARCH)
            await send(ws, "input.text.append", text="take a screenshot")
            if state == "stopped":
                e = await until(ws, "error")
                assert e["code"] == "failed" and e["message"] == "Not completed: No report to export"
            else:
                assert (await answer(ws))["line"] == 'done "ok"'  # the picture was not sent to the client
                await until(ws, "task.updated", state="done")
            assert learned == ["failed" if state == "stopped" else "done"]
            assert names(home) == ["Now.png"]
            prompt = planner.calls[0]["messages"][0].content
            assert "Pictures the user keeps" in prompt and "failed" in prompt
            assert "Now.png" in planner.calls[1]["messages"][-1].content

    asyncio.run(run())
