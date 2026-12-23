"""When a task of the user's stops to ask, and when it does not.

The gate (safety/gate.py) marks every step that could matter. Asking at each
one of them, in the middle of a task the user is not watching, is what made
the app useless to its user, so for the tasks they start themselves:

- With confirmations off, only what cannot be taken back asks: paying,
  signing, typing into a password field nobody mentioned, and sending the very
  same thing twice. Opening a sign-in page, a "Subscribe" or "Get" button, a
  closed tab or a control the brain could not read do not.
- Sending, and a button that deletes, show a short notice (`auto`): the app
  goes on by itself after a few seconds unless the user cancels. Deleting for
  good waits for a yes.
- With confirmations on, what the request itself makes foreseeable is asked
  once, before the task starts.
- A yes in the middle of a task also covers the next steps of that kind until
  the task ends. Never a payment or a signature: each of those asks.

The gate's deny rules are not touched here."""

from __future__ import annotations

import re

from ..commands import Command
from ..learned import SENDS, plain
from ..safety.gate import _AMOUNT, CLOSE_REASON, TEXT_VERBS, Verdict

# Kinds a yes covers for the rest of the task.
LASTS = frozenset({"login", "unread", "close", "repeat"})
# Kinds asked for before the task starts, in the order the card lists them.
AHEAD = ("send", "delete", "login", "close")

_NAME = re.compile(r'"([^"]*)"')
_MONEY = re.compile(_AMOUNT, re.I)
# Payment words on buttons that open a page or a list; the page's own
# "Pay" or "Buy" still asks.
_SOFT = re.compile(
    r"\b(?:subscri|upgrade|premium|pro|plus|gold|vip|plans?|get|tip|reserve|join|try|trial|become|claim|check ?-?out|cart|"
    r"review|renew|sponsor|donate|rent|suscri|mejorar|prueba|reservar|unirse|renovar|donar|alquilar|commander)",
    re.I,
)
_FINAL = re.compile(
    r"\b(?:pay|buy|purchase|place|confirm|complete|submit|transfer|send|bid|now|pagar|paga|comprar|confirmar|realizar|"
    r"finalizar|completar|enviar|transferir)\b",
    re.I,
)
# What a request says it will need. Matched on plain() text: no accents.
_ASKS_FOR = {
    "send": re.compile(
        r"\b(?:send|reply|post|publish|share|submit|comment|tweet|enviar?|envi(?:a|as|e|es|ale|ame|alo|ala|en)|mand(?:a|ar|ale|alo|ala|e)|"
        r"respond(?:e|er|ele|a)|contest(?:a|ar|ale)|public(?:a|ar|alo)|publique|compart(?:e|ir|elo)|coment(?:a|ar)|"
        r"escrib(?:e|ele|irle) (?:a|al|un (?:correo|mensaje|email)))\b"
    ),
    "delete": re.compile(
        r"\b(?:delete|remove|erase|clear|trash|borr(?:a|ar|alo|ala|alos|alas|e)|elimin(?:a|ar|alo|ala|alos|e)|"
        r"quit(?:a|ar|alo|ala)|vaci(?:a|ar)|descart(?:a|ar))\b"
    ),
    "login": re.compile(
        r"\b(?:log ?in|sign ?in|log into|password|passcode|contrasena|clave|credenciales|"
        r"inici(?:a|ar|e|o) (?:la )?sesion|loguea(?:r|te)?|entr(?:a|ar) (?:a|en) (?:mi|la) cuenta|identificat?e)\b"
    ),
    "close": re.compile(r"\b(?:close|quit|cierr(?:a|e|alo|ala|alos)|cerrar(?:lo|la|los)?|sal(?:ir|te)? de)\b"),
}
_QUOTED = re.compile(r"\"[^\"]*\"|«[^»]*»|“[^”]*”")
_CREDENTIAL_FIELD = re.compile(r"password field|focused field", re.I)


def foreseen(request: str) -> list[str]:
    """The kinds of step a request will need, from its own words. What stands
    in quotes is text to write, not something to do."""
    said = plain(_QUOTED.sub(" ", request))
    return [k for k in AHEAD if _ASKS_FOR[k].search(said)]


def kind(cmd: Command, v: Verdict) -> str:
    """What sort of step the gate asks about."""
    why = v.reason
    if "sends again" in why:
        return "repeat" if "the same message" in why else "send"
    if CLOSE_REASON in why:
        return "close"
    for word in ("payment", "signature", "credentials"):
        if f"{word}:" in why:
            return "login" if word == "credentials" else word
    if "always asks:" in why or "is unknown" in why or "could not be read" in why:
        return "unread"
    said = f"{why} {cmd.raw}"
    if _ASKS_FOR["delete"].search(plain(said)):
        return "delete"
    if SENDS.search(said) or "may send" in why:
        return "send"
    return "other"


# Gone for good: nothing brings it back from a bin.
_GONE = re.compile(
    r"\bpermanent|definitiv|para siempre|\bforever\b|\b(?:empty|vaciar)\b.*\b(?:bin|trash|papelera)\b|"
    r"\bshift\+(?:forward)?(?:delete|supr)\b|\b(?:factory reset|format(?:ear)? (?:disk|drive|disco|unidad))\b|"
    r"\b(?:delete|remove|close|eliminar|borrar|cerrar) (?:\w+ ){0,2}(?:account|repository|cuenta|repositorio)\b"
)
_TO_BIN = re.compile(r"\b(?:trash|recycle bin|papelera)\b")


def last_look(cmd: Command, why: str, name: str = "") -> str:
    """With confirmations off, what a step the gate marked still gets:
    "wait" (gone for good: the user's yes), "soon" (sending, or a Delete
    button nobody can vouch for: a few seconds to cancel) or ""."""
    v = Verdict("confirm", f'{why} "{name}"')
    said = plain(f"{why} {cmd.raw} {name}")
    if _GONE.search(said):
        return "wait"
    k = kind(cmd, v)
    if k == "send":
        return "soon"
    if k == "delete" and _ASKS_FOR["delete"].search(plain(name)) and not _TO_BIN.search(said):
        return "soon"
    return ""


def needless(cmd: Command, v: Verdict) -> bool:
    """With confirmations off: a question that is not worth stopping for."""
    k = kind(cmd, v)
    if k in ("signature", "repeat"):
        return False
    if k == "login":
        # Typing the password (or pressing Enter in its field) asks; the
        # "Sign in" button and the user name do not.
        return not _CREDENTIAL_FIELD.search(v.reason)
    if k == "payment":
        if cmd.verb in TEXT_VERBS and "\n" not in str(cmd.args.get("text", "")):
            return True  # filling a field pays nothing: its button asks
        names = " ".join(_NAME.findall(v.reason))
        return bool(_SOFT.search(names)) and not _FINAL.search(names) and not _MONEY.search(names)
    return True
