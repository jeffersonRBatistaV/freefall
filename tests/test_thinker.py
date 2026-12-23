"""`read` lines and the model that thinks next to the one that acts."""

import asyncio

from freefall.commands import Command, parse_line
from freefall.thinker import LONG, Thinker, spec_for
from test_brain import make


class Says:
    def __init__(self, reply):
        self.reply, self.asked = reply, []

    async def stream(self, messages, images=None, max_tokens=0):
        self.asked.append(messages[-1].content)
        yield self.reply


def test_the_read_line():
    assert parse_line("read").args == {"text": ""}
    c = parse_line('read "Ana Ruiz"')
    assert isinstance(c, Command) and c.verb == "read" and c.args == {"text": "Ana Ruiz"}
    assert parse_line("Read the page first") is None


def test_the_thinking_model_is_the_planners_own_unless_one_is_chosen():
    assert spec_for("deepseek:deepseek-flash@low") == "deepseek:deepseek-flash@high"
    assert spec_for("a:b", "c:d") == "c:d"


def test_a_review_tells_only_what_is_wrong():
    ask = lambda reply: asyncio.run(Thinker(Says(reply)).review("t", ["n"], ["press #1"], "s", "text", None))
    assert ask("OK") is None and ask("") is None
    assert ask("WRONG: the sum is 696, not 583") == "the sum is 696, not 583"


def test_only_long_tasks_are_reviewed_and_a_few_times():
    t = Thinker(Says("OK"))
    assert not t.should_review(LONG - 1) and t.should_review(LONG)
    for _ in range(3):
        asyncio.run(t.review("t", [], [], "", "", None))
    assert not t.should_review(99)


def test_read_gives_the_lines_asked_for_and_a_wrong_result_goes_on(monkeypatch):
    monkeypatch.setattr("freefall.thinker.LONG", 1)
    page = "7001 | Ana Ruiz | 20\n7004 | Eva | 9\n7034 | Ana Ruiz | 113"
    says = Says("WRONG: 7034 is missing")

    async def reader():
        return page

    brain, provider, _, _ = make(['read "ana ruiz"', 'click 10 10\ndone "20"', 'done "133"'], max_turns=6, dry_run=False)

    async def settled(*a, **k):
        return False

    brain._settle = settled  # no new pictures here
    brain.reader, brain.thinker = reader, Thinker(says)
    result = asyncio.run(brain.run("suma lo de Ana Ruiz"))
    told = ["\n".join(str(m.content) for m in c["messages"]) for c in provider.calls]
    assert all("7034 | Ana Ruiz | 113" in t and "Eva" not in t for t in told[1:])
    assert "7034 is missing" in told[2]
    assert result.status == "done" and result.summary == "133"
    assert "Eva" in says.asked[0]  # the review reads the whole window


def test_a_tick_on_a_line_named_after_a_bill_is_no_payment():
    from freefall.safety.gate import always_ask_target

    assert always_ask_target({"role": "checkbox", "title": "Pagar la luz"}, weak=True) == ""
    assert always_ask_target({"role": "button", "title": "Borrar Pagar la luz"}, weak=True) == ""
    assert always_ask_target({"role": "button", "title": "Pagar ahora"}, weak=True)
