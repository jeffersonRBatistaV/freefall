"""Steering a running task, long-task limits and `open` on Windows."""

import asyncio

from freefall.brain.prompt import LONG_TASK_HINT, system_prompt
from freefall.config import Config
from freefall.providers.fake import FakeProvider

from test_server import HEADER, ack, client, send, until


def _planner(monkeypatch, replies, seen, gate=None):
    class Planner(FakeProvider):
        async def stream(self, messages, **kw):
            seen.append(messages[-1].content)
            n = len(seen)
            reply = replies[min(n, len(replies)) - 1]
            for i, line in enumerate(reply):
                yield line + "\n"
                if gate is not None and n == 1 and i == 0:
                    await gate.wait()

    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Planner())


def test_text_during_a_task_steers_it(monkeypatch):
    async def run():
        gate, seen = asyncio.Event(), []
        _planner(monkeypatch, [["click 4 6", "click 9 9"], ['done "ok"']], seen, gate)
        async with client() as (ws, s):
            await send(ws, "input.text.append", text="press the first button")
            c = (await until(ws, "computer.commands"))["cmds"][0]
            await send(ws, "input.text.append", text="no, the second one")
            while s.planning is None or not s.planning._steers:
                await asyncio.sleep(0.01)
            await ack(ws, c)
            gate.set()
            # `click 9 9` was planned before the user spoke: it never comes.
            c = (await until(ws, "computer.commands"))["cmds"][0]
            assert c["line"].startswith("done")
            await ack(ws, c)
            await until(ws, "task.updated", state="done")
            assert len(seen) == 2 and "no, the second one" in seen[1]
            assert "press the first button" in seen[1]

    asyncio.run(run())


def test_voice_and_text_steer_one_task(monkeypatch):
    """Typed, then spoken ("search", from the fake recognizer), then typed again: one task with all three."""

    async def run():
        gate, seen = asyncio.Event(), []
        _planner(monkeypatch, [["click 4 6", "click 9 9"], ['done "ok"']], seen, gate)
        async with client() as (ws, s):
            await send(ws, "input.text.append", text="trim the clip")
            c = (await until(ws, "computer.commands"))["cmds"][0]
            await ws.send(HEADER.pack(2, 0, 1) + b"\x00\x10\x00\xf0" * 1200)  # a square wave, not silence
            await send(ws, "input.audio.end")
            while s.planning is None or not s.planning._steers:
                await asyncio.sleep(0.01)
            await send(ws, "input.text.append", text="and add music")
            while s.planning._steers < 2:
                await asyncio.sleep(0.01)
            await ack(ws, c)
            gate.set()
            c = (await until(ws, "computer.commands"))["cmds"][0]
            assert c["line"].startswith("done")
            await ack(ws, c)
            await until(ws, "task.updated", state="done")
            assert all(said in seen[1] for said in ("trim the clip", "search", "and add music"))
            assert len(s.tasks.list()) == 1

    asyncio.run(run())


def test_a_typed_stop_word_stops_the_running_task(monkeypatch):
    async def run():
        gate, seen = asyncio.Event(), []
        _planner(monkeypatch, [["click 4 6"]], seen, gate)
        async with client() as (ws, s):
            await send(ws, "input.text.append", text="press the button")
            await until(ws, "computer.commands")
            await send(ws, "input.text.append", text="stop")
            await until(ws, "task.updated", state="stopped")

    asyncio.run(run())


def test_long_tasks_only_lengthen_acting_modes():
    cfg = Config(acting_turns=40)
    assert cfg.turns_for("drive") == cfg.turns_for("background") == 40
    assert cfg.turns_for("dry-run") == cfg.turns_for("guide") == 6
    assert Config(acting_turns=40, max_turns=3).turns_for("drive") == 3
    assert "Plan:" in LONG_TASK_HINT


def test_open_is_offered_on_windows_only_when_the_client_has_it():
    assert 'open "Name"' not in system_prompt(platform="windows", app_client=True)
    p = system_prompt(platform="windows", app_client=True, can_open=True)
    assert 'open "Name"' in p and "Press win to open Start" not in p
    assert 'open "Name"' not in system_prompt(platform="windows", can_open=True, guide=True)
