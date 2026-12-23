"""A stream can have valid events and still give the planner no text (#832)."""

import asyncio
import json

import httpx
import pytest

from freefall.providers import _http
from freefall.providers.openai_compatible import OpenAICompatibleProvider
from test_brain import make

ROLE = 'data: {"choices":[{"delta":{"role":"assistant"}}]}\n\n'
BLANK = 'data: {"choices":[{"delta":{"content":" \\t\\n"}}]}\n\n'
COMMAND = 'data: {"choices":[{"delta":{"content":"done \\"ready\\""}}]}\n\n'
USAGE = 'data: {"choices":[],"usage":{"prompt_tokens":7}}\n\n'
EMPTY_AT_LIMIT = 'data: {"choices":[{"delta":{},"finish_reason":"length"}]}\n\n'
END = "data: [DONE]\n\n"


def plan(monkeypatch, *bodies, stop=False):
    brain, _, backend, _ = make("", verify_done=False)
    brain.provider = OpenAICompatibleProvider("test", None, "https://example.invalid")
    requests = []

    def reply(request):
        requests.append(request)
        if stop:
            brain.killswitch.trigger("user stop")
        body = bodies[min(len(requests), len(bodies)) - 1]
        return httpx.Response(200, text=body, headers={"content-type": "text/event-stream"})

    async def no_wait(s):
        waits.append(s)

    waits = []
    brain._blip_sleep = no_wait

    async def run():
        async with httpx.AsyncClient(transport=httpx.MockTransport(reply)) as client:
            monkeypatch.setattr(_http, "client", lambda base_url: client)
            return await brain.run("read the label")

    result = asyncio.run(run())
    assert not backend.posted
    return result, waits, [json.loads(r.content)["max_tokens"] for r in requests]


@pytest.mark.parametrize("body", [END, USAGE, ROLE + END, BLANK + BLANK + END, EMPTY_AT_LIMIT])
def test_a_model_that_stays_silent_stops_after_three_more_tries(monkeypatch, body):
    result, waits, _ = plan(monkeypatch, body)
    assert waits == [1.0, 5.0, 15.0]
    assert result.status == "error" and result.failed_model == "openai-compatible:test"
    assert "the planner returned no text" in result.error and "after 3 retries" in result.error
    assert result.commands == 0


def test_an_empty_reply_is_asked_again_a_second_later(monkeypatch):
    result, waits, room = plan(monkeypatch, ROLE + END, COMMAND + END)
    assert result.status == "done" and result.summary == "ready"
    assert waits == [1.0] and room[0] == room[1]


def test_a_reply_that_was_all_thinking_gets_more_room(monkeypatch):
    result, waits, room = plan(monkeypatch, EMPTY_AT_LIMIT + END, EMPTY_AT_LIMIT + END, COMMAND + END)
    assert result.status == "done"
    assert room[1] - room[0] == 2000 and room[2] - room[0] == 4000


def test_text_can_follow_a_role_and_whitespace_and_end_with_usage(monkeypatch):
    result, _, _ = plan(monkeypatch, ROLE + BLANK + COMMAND + USAGE + END)
    assert result.status == "done" and result.commands == 1 and result.summary == "ready"


def test_stopping_before_the_first_token_is_not_a_model_failure(monkeypatch):
    result, _, _ = plan(monkeypatch, END, stop=True)
    assert result.status == "stopped" and result.summary == "user stop"
    assert not result.failed_model
