"""`folder` and `rename`: the user's files put in order, inside fixed rules."""

import asyncio
import json
import os

import pytest

from brain_host import as_brain_host
from freefall.commands import Command, Rejected, parse_line
from freefall.files import FileError
from freefall.folders import Folders, named
from freefall.providers.fake import FakeProvider
from test_server import ack, client, send, until


@pytest.fixture
def home(tmp_path):
    for name in ("Downloads", "Documentos", "Pictures"):
        (tmp_path / name).mkdir()
    d = tmp_path / "Downloads"
    for name in ("Factura 2.pdf", "factura 10.PDF", "Factura 1.pdf", "foto.jpg", "a.crdownload", ".oculto", "sin ext"):
        (d / name).write_text(name, "utf-8")
    os.utime(d / "foto.jpg", (1_767_268_800, 1_767_268_800))  # 2026-01-01 12:00 UTC
    (d / "vieja").mkdir()
    return tmp_path


def box(home, words="ordena mis descargas"):
    return Folders(str(home), home / "log", lambda: words)


def names(folder):
    return sorted(p.name for p in folder.iterdir())


def test_the_lines():
    c = parse_line('rename "Downloads/*.jpg" "Pictures/Viaje {n}"')
    assert isinstance(c, Command) and c.args == {"name": "Downloads/*.jpg", "text": "Pictures/Viaje {n}"}
    assert parse_line('folder "Downloads"').args == {"name": "Downloads"}
    assert isinstance(parse_line('rename "a"'), Rejected)
    assert parse_line("Folder names look fine") is None


def test_only_a_folder_the_user_named():
    assert named("Pon en orden mis IMÁGENES y el escritorio") == {"Pictures", "Desktop"}
    assert named("abre el informe") == set()


@pytest.mark.parametrize(
    "path",
    ["Documents", "C:/Windows", "Downloads/../Documentos", "Downloads/..", "/etc", "Downloads/.git/x", "Pictures/", ""],
)  # fmt: skip
def test_other_places_are_refused(home, path):
    b = box(home)
    with pytest.raises(FileError):
        b.listing(path)
    with pytest.raises(FileError):
        b.rename("Downloads/foto.jpg", path + "/")
    assert (home / "Downloads" / "foto.jpg").exists()


def test_a_link_out_of_the_folder_is_refused(home):
    try:
        (home / "Downloads" / "link").symlink_to(home / "Documentos", target_is_directory=True)
    except OSError:
        pytest.skip("no right to make links here")
    with pytest.raises(FileError):
        box(home).rename("Downloads/foto.jpg", "Downloads/link/")


def test_the_list_shows_what_can_be_moved(home):
    told = box(home).listing("Descargas")
    assert "5 file(s)" in told and "vieja" in told and "foto.jpg (8 B, 2026-01-01)" in told
    assert "crdownload" not in told and "oculto" not in told


def test_a_batch_is_numbered_in_order_and_keeps_its_extensions(home):
    b = box(home)
    n, told = b.rename("Downloads/factura*.pdf", "Downloads/Facturas/Factura {n:3}")
    assert n == 3 and "0 still match" in told
    made = home / "Downloads" / "Facturas"
    assert [p.lower() for p in names(made)] == ["factura 001.pdf", "factura 002.pdf", "factura 003.pdf"]
    assert (made / "Factura 003.PDF").read_text("utf-8") == "factura 10.PDF", "2 comes before 10"
    log = json.loads((home / "log" / ".moves" / f"{b.id}.json").read_text("utf-8"))
    assert len(log) == 3 and log[0]["to"].endswith("Factura 001.pdf")


def test_an_extension_is_never_changed(home):
    b = box(home)
    b.rename("Downloads/foto.jpg", "Downloads/foto.exe")
    b.rename("Downloads/sin ext", "Downloads/{date} nota")
    assert (home / "Downloads" / "foto.exe.jpg").exists()


def test_nothing_is_replaced_and_a_batch_is_all_or_none(home):
    d = home / "Downloads"
    (d / "PDF").mkdir()
    (d / "PDF" / "Factura 2.pdf").write_text("la de antes", "utf-8")
    before = names(d)
    with pytest.raises(FileError, match="already exists"):
        box(home).rename("Downloads/*.pdf", "Downloads/PDF/")
    with pytest.raises(FileError, match="one name"):
        box(home).rename("Downloads/*.pdf", "Downloads/x")
    assert names(d) == before and (d / "PDF" / "Factura 2.pdf").read_text("utf-8") == "la de antes"


def test_a_move_that_fails_half_way_goes_back(home, monkeypatch):
    real, calls, d = os.rename, [], home / "Downloads"
    before = names(d)

    def rename(a, b):
        calls.append(a)
        if len(calls) == 2:
            raise PermissionError("in use")
        real(a, b)

    monkeypatch.setattr(os, "rename", rename)
    with pytest.raises(FileError, match="nothing was moved"):
        box(home).rename("Downloads/*.pdf", "Downloads/Nueva/")
    assert names(d) == before


def test_only_the_capitals_of_a_name_can_change(home):
    box(home).rename("Downloads/foto.jpg", "Downloads/FOTO")
    assert "FOTO.jpg" in names(home / "Downloads")


@pytest.mark.parametrize("asked, moves", [("Mueve los pdf de Descargas a una carpeta PDF", True), ("Abre el correo", False)])
def test_a_task_moves_them_and_the_app_can_undo(monkeypatch, home, asked, moves):
    as_brain_host(monkeypatch, "windows")
    seen = []
    turns = [['folder "Downloads"'], ['rename "Downloads/*.pdf" "Downloads/PDF/"', 'folder "Downloads"'], ['done "listo"']]

    class Planner(FakeProvider):
        async def stream(self, messages, *a, **kw):
            seen.append(messages[0].content + messages[-1].content)
            for line in turns[min(len(seen), len(turns)) - 1]:
                yield line + "\n"

    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Planner())
    monkeypatch.setenv("OPENROUTER_API_KEY", "test-key")

    async def run():
        async with client("background", platform="windows") as (ws, s):
            s.memory = "on"
            s._history.append((s.clock.now(), s.mode, "Hola", "hecho", True))
            s.cfg.provider, s.cfg.files_dir, s.cfg.folders_home = "openrouter:test/planner", str(home / "log"), str(home)
            await send(ws, "input.text.append", text=asked)
            c = (await until(ws, "computer.commands"))["cmds"][0]
            assert c["line"].startswith("done"), "neither line goes to the client"
            await ack(ws, c)
            if moves:
                while (e := await until(ws, "computer.label.updated"))["label"] != "Files moved":
                    pass
                return json.loads(e["detail"])

    told = asyncio.run(run())
    assert "The user's folders (available" in seen[0]
    if moves:
        assert told["n"] == 3 and len(names(home / "Downloads" / "PDF")) == 3
        assert "Factura 1.pdf" in seen[1]
    else:
        assert "did not name" in seen[1] and not (home / "Downloads" / "PDF").exists()
        assert "Factura 1.pdf" not in "".join(seen)
