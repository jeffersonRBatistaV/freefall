"""What the user says is shown while they say it (audio/live_words.py)."""

import asyncio
import json

import pytest

from freefall.audio.live_words import LiveWords
from freefall.config import ConfigError, load_config
from test_early_stt import RATE, CountingSTT, quiet, voiced
from test_server import HEADER, client, send


def ms(calls):
    return [n * 1000 // (RATE * 2) for n in calls]


async def say(stt, *chunks):
    shown = []

    async def show(text):
        shown.append(text)

    words = LiveWords(stt, RATE, show)
    for chunk in chunks:
        for i in range(0, len(chunk), 960):
            words.feed(chunk[i : i + 960])
            await asyncio.sleep(0)
            await asyncio.sleep(0)
    await asyncio.sleep(0.01)
    words.cancel()
    return shown


def test_a_long_request_costs_about_three_times_its_audio():
    stt = CountingSTT()
    asyncio.run(say(stt, voiced(30000)))
    assert len(stt.calls) > 5 and sum(ms(stt.calls)) < 3 * 30000


def test_what_was_said_before_a_pause_is_not_sent_again():
    stt = CountingSTT()
    stt.text = "one"
    shown = asyncio.run(say(stt, voiced(900), quiet(700), voiced(900), quiet(700)))
    assert len(stt.calls) == 4 and max(ms(stt.calls)) < 2000
    assert shown == ["one", "one one"]


def test_silence_and_noise_tags_show_nothing():
    stt = CountingSTT(text="[BLANK_AUDIO]")
    assert asyncio.run(say(stt, quiet(5000))) == [] and stt.calls == []
    assert asyncio.run(say(stt, voiced(2000))) == []


def test_a_failed_run_ends_the_live_words_quietly():
    stt = CountingSTT(fail=True)
    assert asyncio.run(say(stt, voiced(9000))) == [] and len(stt.calls) == 1


@pytest.mark.parametrize("live, partial, final", [("off", 0, 0), ("final", 0, 1), ("on", 1, 1)])
def test_the_app_is_told_what_was_heard_before_the_task_starts(monkeypatch, live, partial, final):
    stt = CountingSTT()
    monkeypatch.setattr("freefall.server.session.make_stt", lambda *a, **kw: stt)

    async def run():
        async with client() as (ws, s):
            s.cfg.stt_live = live
            chunk = voiced(1500)
            for n, i in enumerate(range(0, len(chunk), 960)):
                await ws.send(HEADER.pack(2, 0, n + 1) + chunk[i : i + 960])
            await asyncio.sleep(0.1)
            await send(ws, "input.audio.end")
            seen = []
            while True:
                event = json.loads(await asyncio.wait_for(ws.recv(), 5))
                if event["type"] == "live.transcript":
                    seen.append(event["data"])
                if event["type"] == "task.updated":
                    return seen

    seen = asyncio.run(run())
    assert [e["final"] for e in seen] == [False] * partial + [True] * final
    assert all(e["role"] == "user" and e["text"] == "search for jev" for e in seen)


def test_the_setting_is_checked(monkeypatch, tmp_path):
    monkeypatch.setenv("FREEFALL_STT_LIVE", " ON ")
    assert load_config(overrides={}).stt_live == "on"
    monkeypatch.setenv("FREEFALL_STT_LIVE", "maybe")
    with pytest.raises(ConfigError, match="stt_live must be off, final or on"):
        load_config(overrides={})
