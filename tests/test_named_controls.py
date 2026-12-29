"""The agent's own lines may call a control by its name, also one that only a
line before it brings up. Windows only. End to end: tests/windows_cases `*_nombres`."""

import asyncio

import pytest
from brain_host import as_brain_host
from test_elements import FIELD, SEARCH, SEND, client, frame, payload, send, until
from test_mcp_do import answer, shows

from freefall.commands import LineParser
from freefall.providers.fake import FakeProvider

MESSAGE = dict(n=5, role="AXTextField", title="Message", id="message", x=4, y=34, w=80, h=16)


@pytest.fixture
def agent(monkeypatch):
    def start(*script, **kw):
        planner = FakeProvider(script=list(script))
        monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: planner)
        platform = kw.pop("platform", "windows")
        as_brain_host(monkeypatch, platform)
        return planner, client(decider="fake", platform=platform, **kw)

    return start


def test_only_where_it_is_offered():
    line = 'press "Reply"\n'
    assert LineParser(names=True).feed(line)[0].verb == "named"
    assert not any(getattr(p, "verb", "") == "named" for p in LineParser().feed(line))
    assert LineParser(names=True).feed("press ctrl+a\n")[0].verb == "press"
    assert LineParser(names=True).feed('type "hello"\n')[0].verb == "type"


def test_a_control_the_line_before_brings_up(agent):
    planner, made = agent('press "Search"\ntype "Message" "Hi"\n', 'done "ok"')

    async def run():
        async with made as (ws, s):
            await shows(ws, FIELD, SEARCH)
            await send(ws, "input.text.append", text="write hi")
            assert (await answer(ws))["element"] == dict(table="t1", n=2)
            await shows(ws, MESSAGE, name="t2", seq=18)
            c = await answer(ws)
            assert c["line"] == 'type #5 "Hi"' and c["element"]["table"] == "t2" and c["fill"] is True
            assert "Controls by name" in planner.calls[0]["messages"][0].content

    asyncio.run(run())


def test_one_that_is_not_there_stops_what_follows_and_the_done(agent, monkeypatch):
    monkeypatch.setattr("freefall.brain.loop.NAMED_S", 0.2)
    planner, made = agent('press "Export"\npress #2\npress "Search"\npress return\ndone "exported"\n', 'say "?"')

    async def run():
        async with made as (ws, s):
            await shows(ws, FIELD, SEARCH)
            await send(ws, "input.text.append", text="export it")
            c = (await until(ws, "computer.commands"))["cmds"][0]
            assert c["line"].startswith("say")  # nothing of the first turn was sent
            told = planner.calls[1]["messages"][1].content
            assert 'nothing on screen is called "Export"' in told

    asyncio.run(run())


def test_a_send_by_name_asks_like_any_send(agent):
    _, made = agent('type "Message" "Hi"\npress "Send"\n', 'done "ok"')

    async def run():
        async with made as (ws, s):
            await shows(ws, MESSAGE, SEND)
            await send(ws, "input.text.append", text="write hi")
            assert (await answer(ws))["line"] == 'type #5 "Hi"'
            await ws.send(frame(18, "red"))
            await send(ws, "ax.elements", **payload(MESSAGE, SEND, table="t2", seq=18))
            q = await until(ws, "confirm.request")  # asserts no command went out first
            await send(ws, "confirm.reply", confirm_id=q["confirm_id"], approved=False)

    asyncio.run(run())


def test_a_place_on_the_old_picture_is_not_clicked(agent):
    planner, made = agent('press "Search"\nclick 20 20\n', 'say "?"')

    async def run():
        async with made as (ws, s):
            await shows(ws, FIELD, SEARCH)
            await send(ws, "input.text.append", text="search")
            await answer(ws)
            await shows(ws, MESSAGE, name="t2", seq=18)
            c = (await until(ws, "computer.commands"))["cmds"][0]
            assert c["line"].startswith("say")
            assert "its place was read" in planner.calls[1]["messages"][1].content

    asyncio.run(run())


def test_not_on_a_client_that_cannot_empty_a_field(agent):
    planner, made = agent('done "ok"', platform="macos")

    async def run():
        async with made as (ws, s):
            await shows(ws, FIELD, SEARCH)
            await send(ws, "input.text.append", text="search")
            await until(ws, "computer.commands")
            assert "Controls by name" not in planner.calls[0]["messages"][0].content

    asyncio.run(run())
