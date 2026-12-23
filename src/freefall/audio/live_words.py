"""The words of a push to talk while it is still being said.

The person sees what was understood as they speak, and can stop before
anything runs. What is shown here is only shown: the request itself is the
transcript of the whole recording, made when it ends, as before.

A cloud service bills every call, so what was said before a pause is settled
and not sent again, and each run waits until there is half as much again of
new sound: about three times the audio of the request in all, however long it
is. A run that fails ends the live words of that recording, silently: the
error, if any, comes from the transcription of the whole.
"""

from __future__ import annotations

import asyncio
from collections.abc import Awaitable, Callable

from .early import WINDOW_MS, EarlyTranscriber
from .stt import STT
from .utterance import clean_transcript

FIRST_MS = 1000  # sound before the first run, and the least between two
PAUSE_MS = 600  # quiet that settles what was said before it


class LiveWords:
    """feed(chunk) as the recording arrives; `show(text)` gets all the words
    so far, each time they change; cancel() when the recording ends."""

    def __init__(self, stt: STT, rate: int, show: Callable[[str], Awaitable[None]]):
        self.stt, self.rate, self.show = stt, rate, show
        self._ear = EarlyTranscriber(stt, rate)  # only its sense of what is voice
        self._window = max(2, rate * WINDOW_MS // 1000 * 2)
        self._rest = b""
        self._part = bytearray()  # since the last settled pause
        self._voice = self._quiet = self._sent = 0  # bytes: in the part, at its end, given to the last run
        self._new_voice = False
        self._settled = self._shown = ""
        self._task: asyncio.Task | None = None
        self._over = False

    def feed(self, chunk: bytes) -> None:
        if self._over:
            return
        data = self._rest + chunk
        whole = len(data) - len(data) % self._window
        self._rest = data[whole:]
        for i in range(0, whole, self._window):
            window = data[i : i + self._window]
            if self._ear._level(window) == "voice":
                self._ear._heard = self._new_voice = True
                self._voice += len(window)
                self._quiet = 0
            else:
                self._quiet += len(window)
            self._part += window
        if not self._voice:
            # Nothing said yet: keep only the moment before the first word.
            del self._part[: -self._ms(300)]
            return
        if self._task is not None and not self._task.done():
            return
        settle = self._quiet >= self._ms(PAUSE_MS)
        new = len(self._part) - self._sent
        if (settle or self._new_voice) and (settle or new >= max(self._ms(FIRST_MS), self._sent // 2)):
            self._start(settle)

    def _ms(self, ms: int) -> int:
        return self.rate * ms // 1000 * 2

    def _start(self, settle: bool) -> None:
        part = bytes(self._part)
        self._sent, self._new_voice = len(part), False
        if settle:
            self._part.clear()
            self._voice = self._quiet = self._sent = 0
        self._task = asyncio.get_running_loop().create_task(self._run(part, settle))

    async def _run(self, part: bytes, settle: bool) -> None:
        try:
            words = clean_transcript(await self.stt.transcribe(part, self.rate))
            text = f"{self._settled} {words}".strip()
            if settle:
                self._settled = text
            if text and text != self._shown and not self._over:
                self._shown = text
                await self.show(text)
        except Exception:
            self._over = True

    def cancel(self) -> None:
        self._over = True
        if self._task is not None:
            self._task.cancel()
