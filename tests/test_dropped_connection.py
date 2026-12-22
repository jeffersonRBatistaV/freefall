"""A model connection that drops does not end a long task."""

import asyncio
from types import SimpleNamespace

import httpx
import pytest

from freefall import files
from freefall.providers.base import ProviderError, until_dropped


async def _broken(chunks, exc):
    for c in chunks:
        yield c
    raise exc


def _read(chunks, exc, ran):
    async def go():
        dropped = []
        return [c async for c in until_dropped(_broken(chunks, exc), dropped, lambda: ran)], dropped

    return asyncio.run(go())


def test_what_already_ran_is_kept_and_the_turn_ends():
    assert _read(["click 1 2\n", "ty"], httpx.ReadError("x"), 1) == (["click 1 2\n", "ty"], ["ReadError"])


def test_nothing_ran_or_a_bad_key_is_still_a_failure():
    with pytest.raises(httpx.ReadError):
        _read([], httpx.ReadError("x"), 0)
    with pytest.raises(ProviderError):
        _read(["click 1 2\n"], ProviderError("no", status=401), 1)


def test_a_file_cut_by_the_connection_goes_on_where_it_stopped(monkeypatch):
    waits, asked = [], []

    async def pause(s):
        waits.append(s)

    class Provider:
        timing = SimpleNamespace(truncated=False)

        async def stream(self, messages, *, images=(), max_tokens=0):
            asked.append(len(messages))
            if len(asked) == 1:
                raise httpx.ConnectError("down")
            yield "<h1>" if len(asked) == 2 else "Hi</h1>"
            if len(asked) == 2:
                raise httpx.ReadError("cut")

    monkeypatch.setattr(files, "pause", pause)
    assert asyncio.run(files.compose(Provider(), "a.html", "x", "t", [], None, [])) == "<h1>Hi</h1>\n"
    assert asked == [2, 2, 4] and waits == [1.0, 5.0]
