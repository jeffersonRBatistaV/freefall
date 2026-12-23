"""A task that moved to another app looks at that app's first picture, however late it comes."""

import asyncio
from types import SimpleNamespace

from freefall.brain.loop import Brain
from freefall.capture.ring import FrameRing
from freefall.types import Frame


def test_the_picture_from_before_the_switch_is_not_used():
    async def run():
        ring = FrameRing()

        def frame(seq, captured):
            f = Frame(seq=seq, t=captured, jpeg=b"", width=10, height=10)
            f.meta["captured"] = captured
            return f

        ring.push(frame(1, 1.0))
        me = SimpleNamespace(
            _switched=(2.0, 2.0),
            _loading=None,
            _last_dispatch_t=None,
            cfg=SimpleNamespace(dry_run=False),
            ring=ring,
            killswitch=SimpleNamespace(stopped=False),
        )
        settle = asyncio.create_task(Brain._settle(me))
        await asyncio.sleep(0.05)
        ring.push(frame(2, 1.9))  # sent late, still the old app
        await asyncio.sleep(0.2)
        assert not settle.done()
        ring.push(frame(3, 2.5))
        assert await asyncio.wait_for(settle, 1) is False
        assert me._switched is None

    asyncio.run(run())
