"""Tasks that stop to ask only when it matters (server/permits.py)."""

import asyncio

import pytest
from freefall.commands import parse_line
from freefall.config import Config
from freefall.decide.fake import FakeDecider
from freefall.safety.gate import Verdict
from freefall.server import permits
from freefall.server.dispatch import WireGate
from freefall.server.session import Session


def asks(reason, line="click 5 5", force=True):
    return not permits.needless(parse_line(line), Verdict("confirm", reason, force=force))


@pytest.mark.parametrize(
    "reason",
    [
        'always asks: credentials: button "Sign in"',
        'always asks: credentials: link "Iniciar sesión"',
        'always asks: payment: button "Subscribe"',
        'always asks: payment: button "Suscribirse"',
        'always asks: payment: button "Get"',
        'always asks: payment: button "Try Premium"',
        'always asks: payment: link "Checkout"',
        "always asks: the element table for this frame could not be read",
        "always asks: the focused element is unknown",
        "quits or closes: control+w",
        "sends again: a message was already sent in turn 2 of this task",
        "risk 0.71 >= 0.6",
    ],
)
def test_silly_questions_are_gone_with_confirmations_off(reason):
    assert not asks(reason)


@pytest.mark.parametrize(
    "reason",
    [
        'always asks: payment: button "Pay now"',
        'always asks: payment: button "Comprar ahora"',
        'always asks: payment: button "Place order"',
        'always asks: payment: button "$4.99"',
        'always asks: payment: button "Subscribe for $9.99"',
        'always asks: payment: button "OK" in dialog "Confirm payment of $40"',
        'always asks: payment: button "Оплатить"',
        'always asks: signature: button "Sign here"',
        'always asks: credentials: field "Password" is a password field',
        "always asks: credentials: the focused field is a password field, or could not be read",
        "sends again: the same message to the same place was already sent in turn 1",
    ],
)
def test_what_cannot_be_taken_back_still_asks(reason):
    assert asks(reason)


def test_filling_a_card_field_does_not_ask_but_enter_in_it_does():
    why = 'always asks: payment: field "Card number"'
    assert not asks(why, 'type "4111"')
    assert asks(why, "press return")


@pytest.mark.parametrize(
    "request_, kinds",
    [
        ("pon una canción de Raulín en YouTube", []),
        ("abre la calculadora y suma 45 y 55", []),
        ("envíale a Ana el informe y borra los borradores", ["send", "delete"]),
        ("inicia sesión en el portal y cierra Excel", ["login", "close"]),
        ('escribe en el bloc de notas "borra todo y envía"', []),
        ("send the report and close Word", ["send", "close"]),
        ("comenta un video en youtube", ["send"]),
    ],
)
def test_foreseen_from_the_request(request_, kinds):
    assert permits.foreseen(request_) == kinds


def session(confirmations, request, mine=True):
    s = Session(Config(decider="fake"))
    s.mode, s.cmd_id, s.confirmations = "background", "c1", confirmations
    t = s.tasks.add(request, activate=True)
    s.current = t.id
    if mine:
        s.user_tasks.add(t.id)
    s.sent = []
    s.capabilities = ["confirm.ahead"]

    async def emit(kind, **data):
        s.sent.append((kind, data))
        if kind == "confirm.request":
            s.resolve(data["confirm_id"], s.answer)

    s.emit, s.answer = emit, True
    return s, t


def questions(s):
    return [d for k, d in s.sent if k == "confirm.request"]


def test_one_question_before_the_task_then_none():
    async def run():
        s, t = session(True, "envíale a Ana el informe")
        await s.ask_ahead(t)
        (q,) = questions(s)
        assert q["ahead"] == ["send"]
        gate = WireGate(s, FakeDecider({"risk": 4}))
        for _ in range(3):
            v = await gate.finalize(parse_line("click 5 5"), Verdict("confirm", 'target is button "Enviar"'))
            assert v.action == "allow"
        assert len(questions(s)) == 1
        # What was not foreseen still asks.
        await gate.finalize(parse_line("click 5 5"), Verdict("confirm", 'target is button "Eliminar"'))
        assert len(questions(s)) == 2
        # Another task starts with nothing allowed.
        t2 = s.tasks.add("otra", activate=True)
        s.current = t2.id
        await s.ask_ahead(t2)
        assert not s.permits

    asyncio.run(run())


def test_a_no_before_the_task_asks_step_by_step():
    async def run():
        s, t = session(True, "envíale a Ana el informe")
        s.answer = False
        await s.ask_ahead(t)
        gate = WireGate(s, FakeDecider({"risk": 4}))
        v = await gate.finalize(parse_line("click 5 5"), Verdict("confirm", 'target is button "Enviar"'))
        assert v.action == "deny" and len(questions(s)) == 2

    asyncio.run(run())


def test_confirmations_off_asks_nothing_ahead_and_a_password_once():
    why = 'always asks: credentials: field "Password" is a password field'

    async def run():
        s, t = session(False, "revisa el portal")
        await s.ask_ahead(t)
        assert not questions(s)
        gate = WireGate(s, FakeDecider({"risk": 4}))
        for _ in range(2):
            v = await gate.finalize(parse_line('type "x"'), Verdict("confirm", why, force=True))
            assert v.action == "allow" and v.confirmed
        assert len(questions(s)) == 1 and questions(s)[0]["rest"] is True
        # A silly one goes on, and is never passed to the client as confirmed.
        v = await gate.finalize(
            parse_line("click 5 5"), Verdict("confirm", 'always asks: credentials: button "Sign in"', force=True)
        )
        assert v.action == "allow" and not v.confirmed
        # A payment asks every time.
        for _ in range(2):
            await gate.finalize(
                parse_line("click 5 5"), Verdict("confirm", 'always asks: payment: button "Pay now"', force=True)
            )
        assert len(questions(s)) == 3

        s, t = session(False, "inicia sesión en el portal")
        await s.ask_ahead(t)
        gate = WireGate(s, FakeDecider({"risk": 4}))
        await gate.finalize(parse_line('type "x"'), Verdict("confirm", why, force=True))
        assert not questions(s), "the user said to sign in"

    asyncio.run(run())


def test_a_task_the_user_did_not_start_keeps_every_question():
    async def run():
        s, t = session(False, "inicia sesión", mine=False)
        await s.ask_ahead(t)
        gate = WireGate(s, FakeDecider({"risk": 4}))
        for _ in range(2):
            await gate.finalize(
                parse_line("click 5 5"), Verdict("confirm", 'always asks: credentials: button "Sign in"', force=True)
            )
        assert len(questions(s)) == 2 and "rest" not in questions(s)[0]

    asyncio.run(run())


def off(request, *capabilities):
    s, t = session(False, request)
    s.capabilities = ["confirm.ahead", *capabilities]
    return s, WireGate(s, FakeDecider({"risk": 4}))


@pytest.mark.parametrize(
    "line, reason, auto, waits",
    [
        # A send: a few seconds to cancel, then it goes.
        ("click 5 5", 'target is button "Enviar"', True, False),
        ("press return", 'the focused element is field "Message", where Return may send', True, False),
        # Gone for good: the user's yes, however long it takes.
        ("click 5 5", 'target is button "Eliminar definitivamente"', False, True),
        ("press shift+delete", "deletes: shift+delete", False, True),
        ("click 5 5", 'target is button "Vaciar papelera"', False, True),
        # What the bin gives back, or matters to nobody, is just done.
        ("press delete", "deletes: delete", False, False),
        ("press control+w", "quits or closes: control+w", False, False),
        ("click 5 5", "risk 0.71 >= 0.6", False, False),
    ],
)
def test_with_confirmations_off_only_what_matters_stops(line, reason, auto, waits):
    async def run():
        s, gate = off("haz lo que falta", "confirm.auto")
        s.answer = None  # nobody there
        s.cfg.max_seconds = 0.04
        type(s).ask_s, kept = 0.01, type(s).ask_s
        try:
            v = await gate.finalize(parse_line(line), Verdict("confirm", reason))
        finally:
            type(s).ask_s = kept
        asked = questions(s)
        assert [q.get("auto", False) for q in asked] == ([auto] if auto or waits else [])
        # No answer is a no, also for a send: it is the app that says yes.
        assert v.action == ("deny" if asked else "allow")

    asyncio.run(run())


def test_a_client_that_cannot_count_down_is_not_asked_about_a_send():
    async def run():
        s, gate = off("mándale un mensaje a Ana")
        v = await gate.finalize(parse_line("click 5 5"), Verdict("confirm", 'target is button "Enviar"'))
        assert v.action == "allow" and not questions(s)

    asyncio.run(run())
