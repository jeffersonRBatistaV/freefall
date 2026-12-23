"""`file "name" "..."`: whole files from the planner, and tasks with many parts.

No model: a stand-in planner writes the lines and the file.
"""

import asyncio
from types import SimpleNamespace

import pytest

from brain_host import as_brain_host
from freefall import files
from freefall.brain.loop import SAME_SCREEN_LIMIT, Brain
from freefall.brain.prompt import kept_notes, system_prompt
from freefall.commands import Command, Rejected, parse_line
from freefall.providers.fake import FakeProvider
from test_server import ack, client, send, until

PAGE = "<!doctype html>\n<html><body>" + "<p>row</p>" * 500 + "</body></html>"


def test_the_line():
    c = parse_line('file "shop/index.html" "A page with a \\"Buy\\" button"')
    assert isinstance(c, Command) and c.args == {"name": "shop/index.html", "text": 'A page with a "Buy" button'}
    assert isinstance(parse_line('file "index.html"'), Rejected)
    assert parse_line("File the report under taxes") is None


@pytest.mark.parametrize(
    "name",
    ["../x.html", "C:/x.html", "/etc/x.txt", "a/../../x.html", ".versions/x.html", "x", "run.bat", "x.ps1", "x.exe",
     "x.html.vbs", "x.html:evil.js", "con.txt", "a\\..\\..\\x.md", "x.html.", ""],
)  # fmt: skip
def test_names_that_leave_the_folder_or_run_are_refused(tmp_path, name):
    with pytest.raises(files.FileError):
        files.place(tmp_path, name)


def test_a_link_out_of_the_folder_is_refused(tmp_path):
    (tmp_path / "out").mkdir()
    (tmp_path / "in").mkdir()
    try:
        (tmp_path / "in" / "link").symlink_to(tmp_path / "out", target_is_directory=True)
    except OSError:
        pytest.skip("no right to make links here")
    with pytest.raises(files.FileError):
        files.place(tmp_path / "in", "link/x.html")


class Writer:
    def __init__(self, *parts):
        self.parts, self.asked, self.timing = list(parts), [], SimpleNamespace(truncated=False)

    async def stream(self, messages, *, images=(), max_tokens=0):
        self.asked.append(messages)
        self.timing = SimpleNamespace(truncated=len(self.parts) > 1)
        yield self.parts.pop(0)


def test_a_file_cut_at_the_token_limit_goes_on_and_the_old_one_is_kept(tmp_path):
    maker = files.FileMaker(Writer("```html\nab", "cd\n```"), tmp_path)
    path, _ = asyncio.run(maker.make("a.html", "x", "task", [], []))
    assert path.read_text("utf-8") == "abcd\n"
    with pytest.raises(files.FileError, match="already made"):
        asyncio.run(maker.make("a.html", "x", "task", [], []))
    maker.provider = Writer("new")
    asyncio.run(maker.make("a.html", "make it blue", "task", [], []))
    assert "abcd" in maker.provider.asked[0][1].content, "the model changes what is there"
    assert path.read_text("utf-8") == "new\n"
    assert [p.read_text("utf-8") for p in (tmp_path / files.VERSIONS).iterdir()] == ["abcd\n"]
    assert maker.made("A.html") == path and maker.made(str(path)) == path and maker.made("other.html") is None


def test_scripts_are_made_but_never_opened(tmp_path):
    maker = files.FileMaker(Writer("print(1)"), tmp_path)
    asyncio.run(maker.make("a.py", "x", "task", [], []))
    assert maker.made("a.py") is None


def test_a_page_is_made_and_opened_in_a_real_session(monkeypatch, tmp_path):
    as_brain_host(monkeypatch, "windows")
    seen, shown = [], []
    turns = [['note "Plan: 1 make; 2 open"', 'file "paypal/index.html" "a copy of the page"'],
             ['open "paypal/index.html"'], ['done "made and open"']]  # fmt: skip

    class Planner(FakeProvider):
        async def stream(self, messages, *a, **kw):
            if messages[0].content == files.SYSTEM:
                yield PAGE
                return
            seen.append((messages[0].content, messages[-1].content))
            for line in turns[min(len(seen), len(turns)) - 1]:
                yield line + "\n"

    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Planner())
    monkeypatch.setenv("OPENROUTER_API_KEY", "test-key")
    monkeypatch.setattr(files.FileMaker, "show", lambda self, path: shown.append(path))

    async def run():
        async with client("background", platform="windows") as (ws, s):
            s.cfg.provider, s.cfg.files_dir = "openrouter:test/planner", str(tmp_path)
            await send(ws, "input.text.append", text="copy this page")
            sent = []
            while True:
                c = (await until(ws, "computer.commands"))["cmds"][0]
                sent.append(c["line"])
                await ack(ws, c)
                if c["line"].startswith("done"):
                    break
            await until(ws, "task.updated", state="done")
            return sent

    sent = asyncio.run(run())
    made = tmp_path / "paypal" / "index.html"
    assert made.read_text("utf-8") == PAGE + "\n"
    assert shown == [made]
    assert not [line for line in sent if line.startswith(("file", "open"))], "neither goes to the client"
    assert "Files (available" in seen[0][0] and "is saved" in seen[1][1]


def test_without_a_folder_there_is_no_such_line():
    assert 'file "' not in system_prompt(platform="windows")
    assert 'file "' in system_prompt(platform="windows", files=True)


def test_a_long_task_keeps_its_plan():
    notes = ["Plan: 1 ...; 30 ..."] + [f"Done: part {i}" for i in range(1, 30)]
    kept = kept_notes(notes)
    assert kept[0] == notes[0] and kept[-1] == notes[-1] and len(kept) == 16
    assert kept_notes([*notes, "Plan: new"])[0] != notes[0], "the newest plan wins"
    assert kept_notes(["a"]) == ["a"]


def test_the_same_list_page_for_each_row_is_not_going_in_circles():
    b = SimpleNamespace(_shown=None, _acted_last=True, _screens={}, feedback=[], _circling=False)
    source = frozenset({'text "the list"'})
    for row in range(40):
        for shown in (source, frozenset({f'text "row {row} written"'})):
            Brain._note_screen_change(b, shown)
            assert not b._circling
    assert "circles" not in "".join(b.feedback)
    other = frozenset({'text "row 39 written"'})
    for _ in range(SAME_SCREEN_LIMIT):
        Brain._note_screen_change(b, source)
        Brain._note_screen_change(b, other)
    assert b._circling, "the same two screens with nothing new still stop"


def test_a_report_keeps_the_users_real_values():
    # The rule for copies of a page ("made-up samples") once covered reports too.
    assert "has the real values" in files.SYSTEM and "made-up" in files.SYSTEM


def test_a_table_with_accents_says_its_encoding(tmp_path):
    """LibreOffice read "Peña" as another alphabet, and so does Excel."""
    for name, text, marked in [("a.csv", "Peña,1\n", True), ("b.csv", "Ruiz,1\n", False), ("c.html", "Peña", False)]:
        for given in (text, "\ufeff" + text):  # a planner that copies the mark back
            files.save(tmp_path, tmp_path / name, given)
            assert (tmp_path / name).read_bytes() == (b"\xef\xbb\xbf" if marked else b"") + text.encode()


def test_what_the_browser_says_as_it_closes_is_no_error_of_the_page():
    """It cost a model call to repair a file that was right."""
    from freefall.clone import console_errors

    line = '[1:2:ERROR:CONSOLE(0)] "%s", source: chrome-extension://x/y.js (0)'
    assert console_errors(line % "Unchecked runtime.lastError: The browser is shutting down.") == []
    assert console_errors(line % "ReferenceError: a is not defined") == ["ReferenceError: a is not defined"]
