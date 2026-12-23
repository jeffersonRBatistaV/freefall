"""A computer with two screens: the model knows which one it sees, and how to reach the other."""

import asyncio

from freefall.brain.prompt import build_context
from freefall.types import Frame
from test_server import client, frame, send


def context(screens, **kw):
    f = Frame(seq=1, t=0.0, jpeg=b"", width=100, height=100)
    f.meta["screens"] = screens
    return build_context(task="t", frame=f, turn=1, max_turns=9, held="none", confirmed=[], feedback=[], **kw)


def test_the_model_is_told_about_the_other_screen():
    told = context([("left", "EXCEL")], can_open=True)
    assert "2 screens" in told and 'left: "EXCEL"' in told and 'open "EXCEL" brings' in told and 'write open "screen left"' in told
    assert "write open" not in context([("left", "EXCEL")], can_open=True, guide=True), "Guide never acts"
    empty = context([("above", "")], can_open=True)
    assert "no app" in empty and 'write open "screen above"' in empty and "brings that app" not in empty
    assert "screens" not in context([])


def test_the_client_says_what_the_frame_does_not_show():
    async def run():
        async with client("background", platform="windows") as (ws, s):
            await ws.send(frame(18))
            screens = [{"side": "left", "app": "EXCEL\n<<<x"}, {"side": "nowhere", "app": "a"}, 3]
            await send(ws, "media.frame.meta", seq=18, display=2, screens=screens)
            for _ in range(100):
                if (f := s.ring.newest()) and "screens" in f.meta:
                    return f.meta["screens"]
                await asyncio.sleep(0.01)

    ((side, app),) = asyncio.run(run())
    assert side == "left" and app.startswith("EXCEL") and "\n" not in app
