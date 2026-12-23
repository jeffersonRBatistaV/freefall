"""The app is told what each request spent, from every model call it made."""

import asyncio
import json

from freefall.providers.base import METER, Meter, StreamTiming
from test_server import ack, client, send


def test_every_call_counts_once_and_a_silent_vendor_is_said():
    m = Meter()
    token = METER.set(m)
    try:
        a, b, _running = StreamTiming(), StreamTiming(), StreamTiming()
    finally:
        METER.reset(token)
    StreamTiming()  # outside: another session's
    a.input_tokens, a.output_tokens = 1200, 30
    assert m.take() is None, "none has ended"
    a.mark_done()
    b.mark_done()
    assert m.take() == {"calls": 2, "in": 1200, "out": 30, "silent": 1}
    assert m.take() is None
    assert len(m.calls) == 1


def test_a_task_tells_the_app_its_tokens():
    async def run():
        async with client("dry-run") as (ws, _s):
            await send(ws, "input.text.append", text="find the search field")
            async with asyncio.timeout(15):
                while True:
                    e = json.loads(await ws.recv())
                    if e["type"] == "computer.commands":
                        for c in e["data"]["cmds"]:
                            await ack(ws, c)
                    if e["type"] == "computer.label.updated" and e["data"]["label"] == "Tokens":
                        return json.loads(e["data"]["detail"])

    used = asyncio.run(run())
    assert used["calls"] >= 1 and used["silent"] == used["calls"], "the demo model says nothing about tokens"
