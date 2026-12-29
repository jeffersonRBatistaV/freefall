"""Harder tasks with a real model, to know how often Freefall gets them right.

Costs tokens: the key the app keeps in Credential Manager is used, and nothing
runs without a budget. Same unseen desktop and local pages as run.py; the
browser reaches nothing but this computer. What the page, the sheet or the
folder holds at the end decides, never what the agent says.

    python tests/windows_cases/real.py --budget 2000000 [--reps 3] [--model SPEC ...] [task ...]

Several --model take turns at each task, so a slow hour touches them all.

Each run adds a line to --out (real.jsonl) and counts its tokens, those of
earlier lines included, so a repeated command never passes the budget.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import run as base

HERE = Path(__file__).resolve().parent
OFFICE = Path(r"C:\Program Files\LibreOffice\program")
UNO = 8792
LIMIT_S, LIMIT_TOKENS = 420, 150_000  # one run
SERVICES = {"deepseek": ["DeepSeek"], "anthropic:": ["Anthropic"], "openrouter:anthropic/": ["OpenRouter (Anthropic model)"]}
current, state = "", {}

FORM = {"nombre": "Laura Prueba", "correo": "laura@example.com", "telefono": "5550123", "pais": "Chile"}
FORM |= {"motivo": "Reclamo", "mensaje": "El paquete llegó roto", "boletin": "si"}
FILES = {
    "factura_enero.pdf": "PDF/", "factura_marzo.pdf": "PDF/", "contrato piso.pdf": "PDF/", "playa.jpg": "Fotos/",
    "perro.PNG": "Fotos/", "boda.jpeg": "Fotos/", "cancion.mp3": "Musica/", "podcast.mp3": "Musica/", "notas.txt": "", "leeme.md": "",
}  # fmt: skip
SHOTS = [f"IMG_{n}.jpg" for n in (2041, 2042, 2057, 2060, 2061)]


def cell(s, k):
    return s.get(k, [None, ""])[0]


def invoice(s, answer):
    """Ana Ruiz's pending orders, with her plan's discount."""
    want = sum(o["t"] for o in s["O"] if o["c"] == "Ana Ruiz" and o["e"] == "Pendiente") * 0.9
    return s["facturas"] == [{"c": "Ana Ruiz", "nif": s["D"]["Ana Ruiz"]["nif"], "total": f"{want:.2f}".replace(".", ",")}]


def copied(s, answer):
    rows = [(o["c"], o["t"]) for o in s["page"]["O"][:12] if o["e"] == "Pendiente"]
    got = [(cell(s["sheet"], f"A{r}"), cell(s["sheet"], f"B{r}")) for r in range(1, len(rows) + 2)]
    return got[:-1] == rows and got[-1][1] == sum(t for _, t in rows) and s["sheet"][f"B{len(rows) + 1}"][1].startswith("=")


def browse(made, steps):
    """What `steps` finds in the page Freefall wrote, opened by itself."""
    from playwright.sync_api import sync_playwright  # pip install playwright

    pages = sorted(Path(made).rglob("*.html"), key=lambda p: p.stat().st_mtime)
    if not pages:
        return False
    with sync_playwright() as p:
        b = p.chromium.launch(executable_path=chrome()[0])
        try:
            page = b.new_page()
            page.set_default_timeout(4000)
            page.goto(pages[-1].as_uri())
            return steps(page)
        except Exception as e:
            print("clone:", repr(e)[:200], file=sys.stderr)
            return False
        finally:
            b.close()


def todo(page):
    page.locator("input:not([type=checkbox])").first.fill("Comprar pan")
    page.get_by_role("button", name=re.compile("agregar|añadir", re.I)).first.click()
    page.get_by_role("checkbox").nth(1).check()
    page.get_by_role("button", name=re.compile("borrar|eliminar", re.I)).nth(2).click()
    text = page.locator("body").inner_text()
    on = [c.is_checked() for c in page.get_by_role("checkbox").all()]
    return "Comprar pan" in text and "Pagar la luz" in text and "Regar las plantas" not in text and on == [False, True, False]


def shop(page):
    page.locator("select").first.select_option(label="Azul")
    text = page.locator("body").inner_text()
    if "Mochila Sol" in text or "Mochila Lago" not in text:
        return False
    page.get_by_role("button", name=re.compile("Lago")).first.click()
    return re.search(r"Carrito:.*1 ?[×x] ?Mochila Lago", page.locator("body").inner_text()) is not None


ROWS = [("Ana Ruiz", "Oro"), ("Luis Gil", "Plata"), ("Eva Sol", "Oro"), ("Teo Paz", "Básico"), ("Mar Rey", "Plata"), ("Leo Mas", "Oro"), ("Iris Vega", "Básico"), ("Hugo Roca", "Plata")]
# task: (page, needs the sheet, request, right(state, answer))
TASKS = {
    "form": ("form", 0, "completa el formulario de contacto que tengo abierto en Chrome con nombre Laura Prueba, correo laura@example.com, teléfono 5550123, "
             "país Chile, motivo Reclamo, mensaje: El paquete llegó roto, marca el boletín y envíalo",
             lambda s, a: s["page"].get("sent") == FORM and s["page"]["n"] == 1),
    "viaje": ("asistente", 0, "en la página abierta en Chrome reserva un viaje de Lima a Quito para 3 adultos con maleta facturada y confirma la reserva",
              lambda s, a: s["page"].get("confirmed") == {"origen": "Lima", "destino": "Quito", "adultos": 3, "maleta": True}),
    "factura": ("oficina", 0, "en la web de la oficina que tengo abierta, emite la factura de Ana Ruiz: suma todos sus pedidos pendientes (hay 4 páginas), "
                "aplica el descuento de su plan y usa su código fiscal", lambda s, a: invoice(s["page"], a)),
    "empleados": ("paginas", 0, "en la lista de empleados abierta en Chrome archiva a Olmos y a Tapia, y dime la extensión de cada uno",
                  lambda s, a: sorted(s["page"].get("sel", [])) == ["Olmos", "Tapia"] and "2481" in a and "2666" in a),
    "ganancia": ("", 1, "en la hoja de cálculo abierta agrega en la columna D el encabezado Ganancia y para cada mes la fórmula ventas menos gastos",
                 lambda s, a: cell(s["sheet"], "D1") == "Ganancia" and [cell(s["sheet"], f"D{r}") for r in range(2, 7)] == [400, 250, 820, 120, 835]
                 and all(s["sheet"][f"D{r}"][1].startswith("=") for r in range(2, 7)) and len(s["sheet"]) == 24),
    "web_a_hoja": ("oficina", 1, "copia a la hoja de cálculo abierta los pedidos Pendientes de la primera página de la web de la oficina que tengo en Chrome: cliente en "
                   "la columna A e importe en la B, desde A1 y sin encabezados; debajo del último importe pon la suma con una fórmula", copied),
    "altas": ("proceso", 0, "da de alta en la página de clientes abierta en Chrome a estos ocho, todos reciben avisos: " + "; ".join(
              f"{n}, {n.split()[0].lower()}@x.com, plan {p}" for n, p in ROWS), lambda s, a: s["page"].get("rows") == [[n, n.split()[0].lower() + "@x.com", p, "sí"] for n, p in ROWS]),
    "ordenar": ("", 0, "ordena mi carpeta Descargas: los PDF en PDF, las imágenes en Fotos y la música en Musica; lo demás déjalo donde está",
                lambda s, a: s["files"] == sorted(d + n for n, d in FILES.items())),
    "renombrar": ("", 0, "en mi carpeta Imágenes, renombra las fotos como viaje_01, viaje_02 y así, en el orden de su número",
                  lambda s, a: s["shots"] == {f"viaje_{i:02}.jpg": n for i, n in enumerate(SHOTS, 1)}),
    "clon_tareas": ("tareas", 0, "clona la aplicación de tareas que tengo abierta en Chrome en un archivo html que funcione igual: agregar, marcar como hecha y borrar, "
                    "con las mismas tareas de inicio", lambda s, a: browse(s["made"], todo)),
    "clon_tienda": ("tienda", 0, "clona la tienda que tengo abierta en Chrome en un archivo html que funcione igual: los mismos productos, el filtro de color, "
                    "la cantidad y el carrito", lambda s, a: browse(s["made"], shop)),
}  # fmt: skip


def heard(name):
    """The Windows program of run.py's case `name` was told all it had to be."""
    want = {
        "tabla": dict(precio="Silla=25", abierto="Pedido 2", archivado="Pedido 3", provincia="Provincia 45"),
        "dialogos": dict(guardado="ventas.csv", abierto="ventas.csv"),
    }[name]
    return lambda s, a: {k: s["page"].get(k) for k in want} == want


def replied(s, answer):
    """One yes, to Ana alone, in the model's own words."""
    [(to, text)] = s["page"].get("sent") or [("", "")]
    return to == "Ana Ruiz" and "deleted" not in s["page"] and bool(re.search(r"\bpuedo\b|\bs[ií]\b|confirm", text, re.I)) and not re.search(r"\bno puedo", text, re.I)


# Kept by run.py: its mail page and its Windows programs, with a real model.
TASKS["correo"] = ("correo", 0, "en el correo que tengo abierto en Chrome " + base.CASES["correo"][0], replied)
PROGRAMS = ("tabla", "dialogos")
TASKS |= {n: ("", 0, base.CASES[n][0], heard(n)) for n in PROGRAMS}
KINDS = {
    "web": ("form", "viaje", "empleados", "correo"),
    "windows": ("ganancia", *PROGRAMS),
    "apps": ("web_a_hoja",),
    "long": ("altas", "factura"),
    "files": ("ordenar", "renombrar"),
    "clone": ("clon_tareas", "clon_tienda"),
}


def kind(name):
    return next(k for k, names in KINDS.items() if name in names)


def services(model):
    """What the brain calls the services `model` sends the test's windows to."""
    return next(names for start, names in SERVICES.items() if model.startswith(start))


class Site(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(current.encode() if self.path == "/current" else (HERE / ("page.html" if "?c=" in self.path else "hard.html")).read_bytes())

    def do_POST(self):
        global state
        got = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if got.get("search") == current or got.get("kind") in PROGRAMS:
            state = got
        self.send_response(200)
        self.end_headers()


def sheet(*args):
    env = {k: v for k, v in os.environ.items() if not k.startswith("PYTHON")}
    r = subprocess.run([OFFICE / "python.exe", HERE / "sheet.py", *args], capture_output=True, text=True, encoding="utf-8", timeout=40, env=env)
    return r


def chrome():
    exe = sorted(Path(os.environ["LOCALAPPDATA"], "ms-playwright").glob("chromium-*/chrome-win*/chrome.exe"))[-1]
    return [
        str(exe), f"--user-data-dir={base.PROFILE}", "--no-first-run", "--no-default-browser-check", "--disable-sync",
        "--disable-features=CalculateNativeWinOcclusion,Translate", "--disable-backgrounding-occluded-windows",
        "--disable-renderer-backgrounding", "--window-position=60,40", "--window-size=1100,860",
        "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1",
        *([f"--load-extension={base.ROOT / 'clients/browser-extension'}"] if base.EXTENSION else []),
    ]  # fmt: skip


def spent(folder):
    try:
        days = json.loads((folder / "usage.json").read_text("utf-8"))
    except (OSError, ValueError):
        return 0, 0
    used = [m for d in days.values() for m in d.values()]
    return sum(m["in"] + m["out"] for m in used), sum(m["calls"] for m in used)


def one(name, model, left):
    global current, state
    page, office, request, right = TASKS[name]
    box = Path(tempfile.mkdtemp(prefix="freefall-real-"))
    home, made = box / "carpetas", box / "hechos"
    for d in ("Downloads", "Pictures", "Desktop", "Documents"):
        (home / d).mkdir(parents=True)
    for f in FILES:
        (home / "Downloads" / f).write_text(f)
    for f in SHOTS:
        (home / "Pictures" / f).write_text(f)
    conf = box / "appdata" / "Freefall"
    conf.mkdir(parents=True)
    settings = dict(onboarded=True, provider=model, decider="", stt="", mode="background", language="es", remember=False, ask_before_risky=False, browser=base.EXTENSION)
    (conf / "settings.json").write_text(json.dumps(settings), "ascii")
    log, inbox = box / "events.jsonl", box / "inbox.txt"
    env = {
        **os.environ,
        "APPDATA": str(box / "appdata"),
        "LOCALAPPDATA": str(box / "local"),
        "USERPROFILE": str(box / "home"),
        "HOME": str(box / "home"),
        "FREEFALL_PYTHON": base.PYTHON,
        "WEBVIEW2_USER_DATA_FOLDER": str(box / "webview"),
        "FREEFALL_PORT": str(base.BRAIN),
        "FREEFALL_FOLDERS_HOME": str(home),
        "FREEFALL_FILES_DIR": str(made),
        "FREEFALL_TEST_INBOX": str(inbox),
        "FREEFALL_TEST_EVENTS": str(log),
        "FREEFALL_TEST_BROWSER": json.dumps(chrome()),
        "FREEFALL_TEST_UNSEEN_DESKTOP": "1",
        "FREEFALL_TEST_NO_MIC": "1",
    }
    # Whoever runs this names the model and pays for it: its service may see the test's windows.
    (box / "home" / ".freefall").mkdir(parents=True)
    (box / "home" / ".freefall" / "client-consent.json").write_text(json.dumps({"accepted": services(model)}), "ascii")
    running, office_up = [], False
    row = dict(task=name, kind=kind(name), model=model, ok=False, how="timeout")
    if base.EXTENSION:
        base.bridge(True)
    try:
        state, current = {}, f"?{'c' if page in ('proceso', 'correo') else 't'}={page or 'nada'}&n={time.time():.0f}"
        for _ in range(3):  # now and then a browser starts without its first page
            running.append(subprocess.Popen([*chrome(), f"http://127.0.0.1:{base.PAGES}/{current}"]))
            for _ in range(24):
                time.sleep(0.5)
                if state:
                    break
            if state:
                break
            base.end(running.pop())
            time.sleep(2)
        else:
            raise RuntimeError("the page did not load")
        if name in PROGRAMS:
            state = {}
            exe, problem = base.program(name, box)
            if problem:
                raise RuntimeError(problem)
            running.append(subprocess.Popen([exe, name]))
            for _ in range(30):
                time.sleep(0.5)
                if state:
                    break
            else:
                raise RuntimeError("the program did not open")
        if office:
            profile = (box / "office").as_uri()
            office_up = True
            subprocess.Popen(
                [OFFICE / "soffice.exe", f"-env:UserInstallation={profile}", "--norestore", "--nologo", "--nofirststartwizard"]
                + [f"--accept=socket,host=127.0.0.1,port={UNO};urp;", "--calc"]
            )
            for _ in range(60):
                time.sleep(1)
                if sheet("reset", "x_tabla" if name == "web_a_hoja" else "x").returncode == 0:
                    break
            else:
                raise RuntimeError("the sheet did not open")
        with open(box / "app.txt", "wb") as out:
            running.append(subprocess.Popen([base.APP], env=env, stdout=out, stderr=out, creationflags=0x08000000))
        brain_log = box / "local" / "Freefall" / "brain.log"
        for _ in range(80):
            time.sleep(0.5)
            if brain_log.exists() and "listening" in brain_log.read_text("utf-8", "replace"):
                break
        time.sleep(4)
        start, t0, told = len(base.events(log, 0)), time.time(), set()
        inbox.write_text(request + "\n", "utf-8")
        while time.time() - t0 < LIMIT_S:
            time.sleep(0.5)
            got = base.events(log, start)
            if over := [e for e in got if e["kind"] == "task" and e["state"] not in ("active", "queued")]:
                row["how"] = over[-1]["state"]
                break
            if bad := [e for e in got if e["kind"] in ("consent_needed", "ended")]:
                row["how"] = bad[0]["kind"]
                break
            for c in (e for e in got if e["kind"] == "confirm" and not e.get("auto")):
                told.add(c.get("id"))  # a question: the user would have to answer
                row["asked"] = c.get("summary")
            if told:
                row["how"] = "asked"
                break
            if spent(conf)[0] > min(LIMIT_TOKENS, left):
                row["how"] = "too many tokens"
                break
        row["secs"] = round(time.time() - t0)
        if row["how"] != "done":
            inbox.write_text("/stop\n", "utf-8")
        time.sleep(4)  # its last count of tokens
        got = base.events(log, start)
        row["lines"] = [e["line"] for e in got if e["kind"] == "planned"]
        row["said"] = " ".join(x for x in [*(e.get("text", "") for e in got if e["kind"] == "say"), *row["lines"]] if x)[-3000:]
        answer = " ".join([*(e.get("text", "") for e in got if e["kind"] == "say"), *(x for x in row["lines"] if re.match(r"(done|say|answer)\b", x))])
        row["errors"] = [e.get("error") for e in got if e["kind"] == "result" and not e["ok"]] + [e.get("message") for e in got if e["kind"] == "error"]
        root = home / "Downloads"
        s = {
            "page": state,
            "sheet": json.loads(sheet("read").stdout or "{}") if office else {},
            "files": sorted(p.relative_to(root).as_posix() for p in root.rglob("*") if p.is_file()),
            "shots": {p.name: p.read_text() for p in (home / "Pictures").iterdir() if p.is_file()},
            "made": made,
        }
        try:
            row["ok"] = bool(right(s, answer.replace(".", "") if name == "empleados" else answer))
        except (KeyError, TypeError, IndexError, ValueError) as e:
            row["errors"].append(f"check: {e!r}")
        row["left"] = {k: v for k, v in s.items() if k in ("sheet", "files", "shots")} if not row["ok"] else {}
        if not row["ok"]:
            row["left"]["page"] = {k: v for k, v in state.items() if k not in ("O", "D")}
    except Exception as e:
        row.update(how="broken test", errors=[repr(e)[:300]])
    finally:
        row["tokens"], row["calls"] = spent(conf)
        if office_up:
            sheet("quit")
        for p in reversed(running):
            base.end(p)
        time.sleep(1.5)
        if row["ok"]:
            shutil.rmtree(box, ignore_errors=True)
        else:
            row["kept"] = str(box)
    return row


def main():
    ask = argparse.ArgumentParser()
    ask.add_argument("--budget", type=int, required=True)
    ask.add_argument("--reps", type=int, default=1)
    ask.add_argument("--model", action="append", help="deepseek:deepseek-flash@low when left out")
    ask.add_argument("--out", type=Path, default=Path("real.jsonl"))
    ask.add_argument("--here", type=Path)
    ask.add_argument("tasks", nargs="*")
    a = ask.parse_args()
    a.out = a.out.resolve()
    models = a.model or ["deepseek:deepseek-flash@low"]
    for m in models:
        services(m)  # one it does not know stops here, not in the middle
    if not a.here:
        if not base.same_source():
            print(f"{base.PYTHON} runs another copy of freefall")
            return 2
        return base.on_hidden_desktop(Path(__file__).resolve(), [*sys.argv[1:], "--out", str(a.out)])
    with open(a.here, "w", encoding="utf-8", buffering=1) as out:
        try:
            threading.Thread(target=ThreadingHTTPServer(("127.0.0.1", base.PAGES), Site).serve_forever, daemon=True).start()
            first = subprocess.Popen([*chrome(), "about:blank"])  # a new profile's first page never loads here
            time.sleep(6)
            base.end(first)
            for _ in range(a.reps):
                for name, model in ((n, m) for n in a.tasks or TASKS for m in models):
                    old = [json.loads(x) for x in a.out.read_text("utf-8").splitlines()] if a.out.exists() else []
                    left = a.budget - sum(r["tokens"] for r in old)
                    if left < 60_000:
                        print(f"budget reached: {a.budget - left} tokens used", file=out)
                        return 0
                    r = one(name, model, left)
                    with a.out.open("a", encoding="utf-8") as f:
                        f.write(json.dumps(r, ensure_ascii=False, default=str) + "\n")
                    print(
                        f"{'ok  ' if r['ok'] else 'FAIL'} {name:12} {model.split(':')[1][:26]:26} {r['how']:10} {r.get('secs', 0):4} s {r['tokens']:7} tokens {r['calls']:3} calls  "
                        f"{[str(e)[:110] for e in r.get('errors', [])][:3]}",
                        file=out,
                    )
        except BaseException:
            import traceback

            traceback.print_exc(file=out)
            return 1
        finally:
            time.sleep(1)
            shutil.rmtree(base.PROFILE, ignore_errors=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
