"""An MCP caller that operates the computer itself: it is given the controls,
and its #N mean the ones it was given."""

import asyncio

import pytest
from mcp.shared.memory import create_connected_server_and_client_session as connect
from test_elements import FIELD, RESULT, SEARCH, SEND, client, frame, payload, send, table, until

from freefall.elements import OUT_OF_VIEW, named
from freefall.mcp import build


def texts(result):
    return [c.text for c in result.content if c.type == "text"]


async def answer(ws, ok=True, error=None):
    c = (await until(ws, "computer.commands"))["cmds"][0]
    r = dict(cmd_id=c["cmd_id"], at=1, ok=ok)
    if error:
        r["error"] = error
    await send(ws, "computer.command.results", results=[r])
    return c


async def shows(ws, *els, name="t1", seq=17):
    if seq != 17:
        await ws.send(frame(seq, "black"))
    await send(ws, "ax.elements", **payload(*els, table=name, seq=seq))
    await asyncio.sleep(0.05)


def do(c, *lines):
    return asyncio.create_task(c.call_tool("freefall_do", {"lines": list(lines)}))


def test_it_sees_the_controls_acts_and_is_told_what_changed():
    async def run():
        async with client() as (ws, s), connect(build(s)) as c:
            await shows(ws, FIELD, SEARCH, SEND, RESULT)
            first = await do(c)
            assert '#1 textfield "Search" | #2 button "Search"' in texts(first)[0]  # one row of the screen
            assert not any(x.type == "image" for x in first.content)
            work = do(c, "press #2")
            assert (await answer(ws))["element"] == dict(table="t1", n=2)
            await shows(ws, FIELD, SEARCH, SEND, {**RESULT, "value": "Three found"}, name="t2", seq=18)
            said = texts(await work)[0]
            assert said.startswith("ok") and "Three found" in said and "#2" not in said
            assert "#2 button" in texts(await do(c))[0]  # no lines: all of it again

    asyncio.run(run())


def test_a_control_is_called_by_its_name_and_a_field_holds_just_the_text():
    async def run():
        async with client() as (ws, s), connect(build(s)) as c:
            await shows(ws, FIELD, SEARCH, SEND)
            work = do(c, 'type "Search" "cats"', 'press "Search"')
            typed = await answer(ws)
            assert typed["line"] == 'type #1 "cats"' and typed["element"]["n"] == 1
            assert (await answer(ws))["element"]["n"] == 2
            assert texts(await work)[0].startswith("ok, all 2 lines ran")

    asyncio.run(run())


def test_it_stops_at_the_line_that_cannot_run_and_says_which():
    async def run():
        async with client() as (ws, s), connect(build(s)) as c:
            await shows(ws, FIELD, SEARCH)
            work = do(c, "press #2", 'press "Export"', "press #2")
            await answer(ws)
            said = texts(await work)[0]
            assert 'Stopped at line 2 of 3, `press "Export"`: nothing on screen is called "Export"' in said

    asyncio.run(run())


def test_a_control_that_moved_is_pressed_where_it_is_now():
    async def run():
        async with client() as (ws, s), connect(build(s)) as c:
            await shows(ws, FIELD, SEARCH)
            await do(c)
            work = do(c, "press #2")
            await answer(ws, ok=False, error="stale_target")
            await shows(ws, FIELD, {**SEARCH, "y": 40}, name="t2", seq=18)
            assert (await answer(ws))["element"] == dict(table="t2", n=2)
            assert texts(await work)[0].startswith("ok")

    asyncio.run(run())


def test_the_rest_of_the_page_is_told_apart_and_found_by_name():
    t = table(FIELD, SEARCH, {**SEND, "y": 900, "off": True})
    assert [r for r, _ in t.rows()] == ['#1 textfield "Search" | #2 button "Search"', OUT_OF_VIEW, '#3 button "Send"']
    assert named(t, "send") == [3] and t.get(3)["title"] == "Send"
    assert not any("Send" in x for x in t.lines())  # the picture does not show it
    assert len(table(FIELD, {**SEND, "y": 900}).rest) == 0


def test_a_number_means_the_control_it_was_given():
    # The list changed after the caller looked: #2 is now another control. The
    # client is told the old list, and refuses what is no longer there.
    async def run():
        async with client() as (ws, s), connect(build(s)) as c:
            await send(ws, "ax.elements", **payload(FIELD, SEARCH))
            await asyncio.sleep(0.05)
            await c.call_tool("freefall_observe", {})
            await send(ws, "ax.elements", **{**payload(FIELD, {**SEND, "n": 2}), "table": "t2"})
            await asyncio.sleep(0.05)
            work = asyncio.create_task(c.call_tool("freefall_do", {"lines": ["press #2"]}))
            assert (await answer(ws, ok=False, error="stale_target"))["element"] == dict(table="t1", n=2)
            await shows(ws, FIELD, {**SEND, "n": 2}, name="t3", seq=18)
            assert "#2 is no longer there" in texts(await work)[0]

    asyncio.run(run())


@pytest.mark.parametrize("line", ["press #3", 'press "Send"'])
@pytest.mark.parametrize("where", [{}, {"y": 900, "off": True}])
def test_sending_still_asks_the_user(line, where):
    async def run():
        async with client() as (ws, s), connect(build(s)) as c:
            await shows(ws, FIELD, SEARCH, {**SEND, **where})
            await c.call_tool("freefall_observe", {})
            work = do(c, line)
            q = await until(ws, "confirm.request")  # no command went out first
            await send(ws, "confirm.reply", confirm_id=q["confirm_id"], approved=False)
            assert "denied" in texts(await work)[0]

    asyncio.run(run())


def test_an_option_is_chosen_by_its_name():
    where = {"n": 5, "role": "combobox", "title": "Country", "label": "options: Chile | Peru", "value": "Chile", "x": 4, "y": 30, "w": 60, "h": 14}

    async def run():
        async with client() as (ws, s), connect(build(s)) as c:
            await shows(ws, FIELD, where)
            work = do(c, 'press "Peru"')
            assert (await answer(ws))["line"] == 'type #5 "Peru"'
            await work

    asyncio.run(run())


def test_an_address_opens_in_the_browser_however_it_is_put_and_wait_reads_the_options():
    async def run():
        async with client() as (ws, s), connect(build(s)) as c:
            await shows(ws, FIELD, {**RESULT, "role": "combobox", "title": "From", "label": "options: Lima | Quito", "value": "Quito"})
            work = do(c, 'open "Google Chrome"', 'open "http://127.0.0.1/a" in Chrome', 'wait "Lima"')
            assert (await answer(ws))["line"] == 'open "http://127.0.0.1/a"'
            assert texts(await work)[0].startswith("ok, all 3 lines ran")

    asyncio.run(run())
