"""Permissions answered by voice: what counts as yes or no, and that words
said while a question waits are never taken for a new task."""

import asyncio

import pytest

from freefall.audio.utterance import spoken_answer
from test_server import DELETE, as_brain_host, client, until


@pytest.mark.parametrize(
    "said, answer",
    [("Sí.", "yes"), ("¡Sí, claro!", "yes"), ("dale, hazlo", "yes"), ("Sí, por favor", "yes"), ("Yes", "yes"),
     ("No.", "no"), ("no, no lo hagas", "no"), ("No confirmo", "no"), ("si no", None), ("no sé", None),
     ("abre el correo", None), ("", None), ("si la ves avísame", None)],
)
def test_what_answers_a_question(said, answer):
    assert spoken_answer(said) == answer


def test_paying_and_deleting_take_the_word_confirm():
    assert spoken_answer("sí", strict=True) == "confirm?"
    assert spoken_answer("Sí, confirmo", strict=True) == "yes"
    assert spoken_answer("no", strict=True) == "no"


def test_words_said_while_a_question_waits_answer_it(monkeypatch):
    as_brain_host(monkeypatch, "macos")

    async def run():
        async with client("background") as (ws, s):
            work = asyncio.create_task(s.call("act", lines=[DELETE]))
            q = await until(ws, "confirm.request")
            assert list(s.asking) == [q["confirm_id"]]
            await s.heard("no, gracias")
            said = await until(ws, "live.transcript")
            assert said["text"] == "no" and s.pending, "the app answers, as with its button"
            s.resolve(q["confirm_id"], False)
            assert "denied" in (await work)[-1]
            assert not s.asking

    asyncio.run(run())
