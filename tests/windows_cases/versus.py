"""The same model, request and page through different tools: which is faster?

Claude Code (`claude -p`, the signed-in account's plan) does each task with one
set of tools and nothing else:

    now        this Freefall over MCP
    before     another checkout's Freefall over MCP (--before PATH)
    extension  the Claude browser extension, in the browser where it is installed

    python tests/windows_cases/versus.py --who now [--model haiku] [--reps 3] [task ...]

Freefall runs on the unseen desktop of run.py. What the page or the program
holds at the end decides. Each run adds a line to --out (versus.jsonl).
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
from http.server import ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
TASKS = {
    "form": "completa el formulario de contacto con nombre Laura Prueba, correo laura@example.com, teléfono 5550123, país Chile, motivo Reclamo, "
    "mensaje: El paquete llegó roto, marca el boletín y envíalo",
    "viaje": "reserva un viaje de Lima a Quito para 3 adultos con maleta facturada y confirma la reserva",
    "correo": "responde al correo de Ana Ruiz que sí puedo el jueves a las 10",
    "empleados": "archiva a Olmos y a Tapia en la lista de empleados (tiene varias páginas) y dime la extensión de cada uno",
    "factura": "emite la factura de Ana Ruiz: suma todos sus pedidos pendientes (hay 4 páginas), aplica el descuento de su plan y usa su código fiscal",
}
LIMIT_S = 240


def log(line, out):
    print(line, file=out, flush=True)


def claude(request, who, model, effort, servers, cwd):
    """One headless Claude Code run: seconds, what it used and what it said."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("CLAUDE")}
    config = cwd / "mcp.json"
    config.write_text(json.dumps({"mcpServers": servers}), "utf-8")
    exe = shutil.which("claude")
    line = [exe, "-p", request, "--model", model, "--effort", effort, "--tools", "ToolSearch", "--setting-sources", "", "--strict-mcp-config"]
    line += ["--mcp-config", str(config), "--no-session-persistence", "--output-format", "stream-json", "--verbose"]
    line += ["--chrome", "--allowedTools", "mcp__claude-in-chrome"] if who == "extension" else ["--no-chrome", "--allowedTools", "mcp__freefall"]
    if who != "extension":  # those hand the task to Freefall's own model: there is none here
        line += ["--disallowedTools", "mcp__freefall__freefall_run_task,mcp__freefall__freefall_decide"]
    start = time.time()
    p = subprocess.Popen(line, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, creationflags=0x08000000)
    late = threading.Timer(LIMIT_S, lambda: subprocess.run(["taskkill", "/PID", str(p.pid), "/T", "/F"], capture_output=True))
    late.start()
    row, steps = dict(how="cut"), []
    for raw in p.stdout:
        try:
            r = json.loads(raw)
        except ValueError:
            continue
        at = round(time.time() - start, 1)
        if r["type"] == "system" and r.get("subtype") == "init":
            row["servers"] = [(s["name"], s["status"]) for s in r["mcp_servers"]]
        elif r["type"] in ("assistant", "user") and isinstance(r["message"]["content"], list):
            for c in r["message"]["content"]:
                if c["type"] == "tool_use":
                    steps.append([at, c["name"].split("__")[-1], c["input"]])
                elif c["type"] == "tool_result":
                    said = c["content"] if isinstance(c["content"], str) else " ".join(x.get("text", f"<{x['type']}>") for x in c["content"])
                    steps.append([at, "->", said[:1500]])
        elif r["type"] == "result":
            u = r["usage"]
            row |= dict(how=r["subtype"], said=r.get("result", ""), secs=round(r["duration_ms"] / 1000, 1), turns=r["num_turns"], usd=round(r["total_cost_usd"], 5))
            row |= dict(read=u["input_tokens"] + u["cache_creation_input_tokens"] + u["cache_read_input_tokens"], wrote=u["output_tokens"])
    p.wait()
    late.cancel()
    return row | dict(start=start, wall=round(time.time() - start, 1), steps=steps)


def main():
    ask = argparse.ArgumentParser()
    ask.add_argument("--who", choices=("now", "before", "extension"), required=True)
    ask.add_argument("--before", type=Path)
    ask.add_argument("--model", default="haiku")
    ask.add_argument("--effort", default="low")
    ask.add_argument("--reps", type=int, default=1)
    ask.add_argument("--out", type=Path, default=Path("versus.jsonl"))
    ask.add_argument("--no-extension", action="store_true", help="now: without Freefall's own browser extension")
    ask.add_argument("--here", type=Path)
    ask.add_argument("tasks", nargs="*")
    a = ask.parse_args()
    root = a.before.resolve() if a.who == "before" else HERE.parents[1]
    os.environ["FREEFALL_APP"] = str(root / "clients/windows-app/target/debug/freefall-app.exe")
    os.environ["FREEFALL_PYTHON"] = str(root / ".venv/Scripts/python.exe")
    os.environ["FREEFALL_BROWSER"] = "1" if a.who == "now" and not a.no_extension else "0"
    import real
    import run as base

    if not a.here and a.who != "extension":
        return base.on_hidden_desktop(Path(__file__).resolve(), [*sys.argv[1:], "--out", str(a.out.resolve())])
    box = Path(tempfile.mkdtemp(prefix="freefall-versus-"))
    seen = []

    class Site(real.Site):
        def do_GET(self):
            if self.path.startswith("/ir/"):  # the address the request names
                page = {"viaje": "asistente", "empleados": "paginas", "factura": "oficina"}.get(self.path[4:], self.path[4:])
                real.current = f"?{'c' if page == 'correo' else 't'}={page}&n={time.time():.0f}"
                self.send_response(302)
                self.send_header("Location", "/" + real.current)
                self.end_headers()
                return
            super().do_GET()

        def do_POST(self):
            before = real.state
            super().do_POST()
            if real.state is not before:
                seen.append((time.time(), real.state))

    threading.Thread(target=ThreadingHTTPServer(("127.0.0.1", base.PAGES), Site).serve_forever, daemon=True).start()
    running, servers = [], {}
    with open(a.here or box / "out.txt", "w", encoding="utf-8", buffering=1) as out:
        try:
            if a.who != "extension":
                servers = freefall(base, real, box, running, seen)
            for _ in range(a.reps):
                for name in a.tasks or TASKS:
                    real.state, real.current = {}, "?t=nada&n=1"
                    time.sleep(2)
                    seen.clear()
                    cwd = box / "claude"
                    cwd.mkdir(exist_ok=True)
                    row = dict(task=name, who=a.who + ("-no-extension" if a.no_extension else ""), model=a.model)
                    row |= claude(f"Abre http://127.0.0.1:{base.PAGES}/ir/{name} en Chrome y {TASKS[name]}", a.who, a.model, a.effort, servers, cwd)
                    said = row.get("said", "")
                    try:
                        s = {"page": real.state}
                        row["ok"] = bool(real.TASKS[name][3](s, re.sub(r"(\d)[.,](\d)", r"\1\2", said) if name == "empleados" else said))
                    except (KeyError, TypeError, IndexError, ValueError):
                        row["ok"] = False
                    if seen:
                        row["loaded"], row["done"] = round(seen[0][0] - row["start"], 1), round(seen[-1][0] - row["start"], 1)
                    if not row["ok"]:
                        row["left"] = {k: v for k, v in real.state.items() if k not in ("O", "D")}
                    with a.out.open("a", encoding="utf-8") as f:
                        f.write(json.dumps(row, ensure_ascii=False) + "\n")
                    log(
                        f"{'ok  ' if row['ok'] else 'FAIL'} {name:10} {a.who:9} {a.model:8} {row.get('secs', 0):6} s  page {row.get('loaded')}..{row.get('done')}  "
                        f"{row.get('turns')} turns  read {row.get('read')}  wrote {row.get('wrote')}  ${row.get('usd')}  {row['how']}",
                        out,
                    )
        except BaseException:
            import traceback

            traceback.print_exc(file=out)
        finally:
            for p in reversed(running):
                base.end(p)
            if a.who == "now":
                base.bridge(False)
            time.sleep(1.5)
            shutil.rmtree(base.PROFILE, ignore_errors=True)
    if not a.here:
        print((box / "out.txt").read_text("utf-8"), end="")
    shutil.rmtree(box, ignore_errors=True)
    return 0


def freefall(base, real, box, running, seen):
    """The app and a browser on this desktop, shared with Claude Code; how to reach it."""
    if base.EXTENSION:
        base.bridge(True)
    first = subprocess.Popen([*real.chrome(), "about:blank"])  # a new profile's first page never loads here
    time.sleep(6)
    base.end(first)
    for d in ("home/.freefall", "appdata/Freefall", "local", "carpetas"):
        (box / d).mkdir(parents=True)
    settings = dict(onboarded=True, provider="vllm:none", decider="", stt="", mode="background", language="es", remember=False)
    settings |= dict(ask_before_risky=False, share_for_tools=True, browser=base.EXTENSION)
    (box / "appdata/Freefall/settings.json").write_text(json.dumps(settings), "ascii")
    (box / "home/.freefall/client-consent.json").write_text(json.dumps({"accepted": []}), "ascii")
    real.current = "?t=tareas&n=1"  # any page that says it is there
    for _ in range(4):
        running.append(subprocess.Popen([*real.chrome(), f"http://127.0.0.1:{base.PAGES}/{real.current}"]))
        for _ in range(24):
            time.sleep(0.5)
            if seen:
                break
        if seen:
            break
    else:
        raise RuntimeError("the page did not load")
    home = {"USERPROFILE": str(box / "home"), "HOME": str(box / "home"), "FREEFALL_PORT": str(base.BRAIN)}
    env = {**os.environ, **home, "APPDATA": str(box / "appdata"), "LOCALAPPDATA": str(box / "local"), "FREEFALL_PYTHON": base.PYTHON}
    env |= {"WEBVIEW2_USER_DATA_FOLDER": str(box / "webview"), "FREEFALL_TEST_INBOX": str(box / "inbox.txt"), "FREEFALL_FOLDERS_HOME": str(box / "carpetas")}
    env |= {"FREEFALL_TEST_EVENTS": str(box / "events.jsonl"), "FREEFALL_TEST_UNSEEN_DESKTOP": "1", "FREEFALL_TEST_NO_MIC": "1"}
    env |= {"FREEFALL_TEST_BROWSER": json.dumps(real.chrome())}
    with open(box / "app.txt", "wb") as said:
        running.append(subprocess.Popen([base.APP], env=env, stdout=said, stderr=said, creationflags=0x08000000))
    for _ in range(80):
        time.sleep(0.5)
        if any(e["kind"] == "ready" for e in base.events(box / "events.jsonl", 0)):
            break
    else:
        raise RuntimeError("Freefall did not start: " + (box / "app.txt").read_text("utf-8", "replace")[-800:])
    time.sleep(4)
    return {"freefall": dict(command=base.PYTHON, args=["-m", "freefall.cli", "mcp"], env=home)}


if __name__ == "__main__":
    sys.exit(main())
