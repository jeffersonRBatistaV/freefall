"""An exam for a decision model: does it know the next step on a real screen?

    python tests/windows_cases/decide_exam.py record screens.jsonl [case ...]
    python tests/windows_cases/decide_exam.py ask screens.jsonl MODEL [--url http://127.0.0.1:11434/v1]

`record` runs scripted cases of run.py, and two of real.py's pages, in the real
app and keeps each screen with the step the script took there. `ask` puts each
to a System One server (Ollama by default) as Freefall would: the goal, the
values it may write, the controls, and one choice among them. Nothing is
pressed. It counts how often the model is right, how often when it is sure, and
how long it takes.
"""

import argparse
import json
import re
import statistics
import sys
import time
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run  # noqa: E402

HARD = f"http://127.0.0.1:{run.PAGES}/?t="
# case: (goal as the planning model would put it, the values it may write)
GOALS = {
    "correo": ("Reply to Ana Ruiz's mail and send the reply", ["Sí, puedo el jueves a las 10."]),
    "video": ("Play a video of a guitar lesson for beginners", []),
    "cita": ("Book an appointment for 15 de marzo at 10:30", ["Laura Prueba"]),
    "calendario": ("Create the calendar event and save it", ["Dentista", "20/03/2027", "16:00"]),
    "alta": ("Add a new client who gets notices (avisos) and save it", ["Ana Ruiz", "ana@x.com", "Oro"]),
    "listas": ("Search a trip from Lima to Quito, returning to Lima", ["Lima", "Quito"]),
    "mensaje": ("Send Marta the message", ["Llego en 10 minutos"]),
    "escritorio": ("Add a new client who gets notices (avisos) and save it", ["Ana Ruiz", "ana@x.com", "Oro"]),
    "form": ("Fill in the contact form, reason Reclamo, with the newsletter (boletín), and send it",
             ["Laura Prueba", "laura@example.com", "5550123", "Chile", "El paquete llegó roto"]),
    "viaje": ("Book a trip from Lima to Quito for 3 adults with checked luggage (maleta facturada) and confirm it", ["Lima", "Quito"]),
}  # fmt: skip

CLIENT = [
    'press {button "Nuevo cliente"}',
    'type {field "Nombre} "Ana Ruiz"\ntype {field "Correo} "ana@x.com"\ntype {combobox "Plan"} "Oro"\npress {checkbox "Recibe avisos"}',
    'press {button "Guardar"}',
]
EXTRA = {
    "alta": ([f'open "{run.SITE}proceso"', *CLIENT, '{text "Clientes"}done "Hecho"'], lambda s, files: len(s["rows"]) == 1),
    "escritorio": (['open "Clientes"', *CLIENT, '{?button "Nuevo cliente"}done "Hecho"'], lambda s, files: len(s["rows"]) == 1),
    "form": (
        [
            f'open "{HARD}form"',
            'type {field "Nombre} "Laura Prueba"\ntype {field "Correo} "laura@example.com"\ntype {field "Teléfono} "5550123"\n'
            'type {combobox "País} "Chile"\npress {radio "Reclamo"}\ntype {field "Mensaje} "El paquete llegó roto"\npress {checkbox "Recibir el boletín"}',
            'press {button "Enviar"}',
            '{text "Mensaje recibido. Gracias."}done "Enviado"',
        ],
        lambda s, files: True,
    ),
    "viaje": (
        [
            f'open "{HARD}asistente"',
            'type {combobox "Origen} "Lima"\ntype {combobox "Destino} "Quito"',
            'press {button "Siguiente"}',
            'press {button "Agregar adulto"}',
            '{text "2"}press {button "Agregar adulto"}',
            '{text "3"}press {checkbox "Maleta facturada"}',
            'press {button "Siguiente"}',
            'press {button "Confirmar reserva"}',
            '{text "Reserva confirmada"}done "Reservado"',
        ],
        lambda s, files: True,
    ),
}


def record(out, names):
    """Runs on the hidden desktop: see run.main."""
    for name, (script, right) in EXTRA.items():
        run.CASES[name] = (GOALS[name][0], script, "background", None, right)

    class Model(run.Model):
        def do_POST(self):
            before, seen = len(run.turns), len(run.asked)
            turn = run.turns[0] if run.turns else ""
            super().do_POST()
            if turn and len(run.turns) < before:
                screen = run.asked[seen].split("\n", 2)[2]
                row = dict(case=current[0], step=run.fill(turn, screen), screen=screen)
                with open(out, "a", encoding="utf-8") as f:
                    f.write(json.dumps(row, ensure_ascii=False) + "\n")

    class Site(run.Site):
        def do_GET(self):
            if "?t=" in self.path or self.path == "/current":
                if self.path != "/current":
                    current[1] = self.path[1:]
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.end_headers()
                self.wfile.write(current[1].encode() if self.path == "/current" else (run.HERE / "hard.html").read_bytes())
            else:
                super().do_GET()

    current, one = ["", ""], run.one

    def named(name):
        current[0] = name
        return one(name)

    run.Model, run.Site, run.one = Model, Site, named
    sys.argv = [sys.argv[0], "--here", sys.argv[2], *(names or GOALS)]
    return run.main()


LINE = re.compile(r'^(#\d+) (\w+)(?: "((?:[^"\\]|\\.)*)")?(.*?) @\d+,\d+$', re.M)
# What a drop-down is to hold: writing it there is as right as opening it.
HOLDS = {"Origen": "Lima", "Destino": "Quito", "Vuelta": "Lima", "Plan": "Oro", "País": "Chile"}
PASSIVE = ("text", "image", "group", "document", "window", "pane", "titlebar", "toolbar", "scrollbar", "list", "table", "menubar")
WRITTEN = ("field", "combobox")
BROWSER = re.compile(r"^(Address and search bar|Minimize|Maximize|Restore|Close|Back|Forward|Reload|New Tab|Chromium|Extensions|You|Side panel|Bookmark this tab|View site information|Search tabs|Tab search|Translate|Choose Language|Download Chrome|Spanish$|English$|Untitled$|Prueba$|Chrome for Testing|Restore pages|Chromium)", re.I)  # fmt: skip


def controls(screen):
    """number -> [role, name, the rest of its line]."""
    return {m[1]: [m[2], m[3] or "", m[4].strip()] for m in LINE.finditer(screen) if m[2] not in PASSIVE and not BROWSER.match(m[3] or "")}


def said(screen):
    """What the screen says besides its controls."""
    return [m[3] for m in LINE.finditer(screen) if m[2] == "text" and m[3] and not BROWSER.match(m[3])]


def exam(rows):
    """(kind, goal, values, controls, texts, right answers) of each decision."""
    out, last = [], {}
    for row in rows:
        goal, values = GOALS[row["case"]]
        has, texts = controls(row["screen"]), said(row["screen"])
        lines = row["step"].splitlines()
        if lines[0].startswith("open "):
            continue
        if lines[0].startswith("done "):
            if row["case"] == "mensaje":
                continue  # its page does not say that it was sent
            out.append(("done", goal, values, has, texts, {"done"}))
            last[row["case"]] = (has, texts)
            continue
        # Any field of a form may come first; the state is told on after each.
        todo = [re.match(r'(press|type) (#\d+)(?: "(.*)")?$', x) for x in lines]
        while todo:
            state = {n: list(c) for n, c in has.items()}
            right = {(m[1], m[2], m[3]) for m in todo}
            right |= {("type", n, HOLDS[has[n][1]]) for _, n, _ in right if n in has and has[n][1] in HOLDS}
            if row["case"] == "listas":  # its three drop-downs, in any order
                right |= {("type", n, HOLDS[c[1]]) for n, c in has.items() if c[1] in HOLDS and f'"{HOLDS[c[1]]}"' not in c[2]}
            out.append(("step", goal, values, state, texts, right))
            m = todo.pop(0)
            if m[2] in has:
                has[m[2]][2] = f'= "{m[3]}"' if m[1] == "type" else has[m[2]][2] + " (checked)"
    # A screen of another task: nothing on it helps.
    names = list(last)
    for i, name in enumerate(names):
        goal, values = GOALS[names[(i + 3) % len(names)]]
        if goal != GOALS[name][0]:
            out.append(("none", goal, values, *last[name], {"none"}))
    return out


def options(goal, values, has):
    """At most 24 steps: those that share words with the goal first."""
    words = {w for w in re.findall(r"\w{3,}", " ".join([goal, *values]).lower())}
    steps = []
    for n, (role, name, rest) in has.items():
        if "(disabled)" in rest:
            continue
        shared = len(words & set(re.findall(r"\w{3,}", name.lower())))
        if role in WRITTEN:
            if not any(f'"{v}"' in rest for v in values):
                steps += [(shared + 1, ("type", n, v), f'write "{v}" in {role} "{name}"') for v in values]
            if role == "field":
                continue
        steps.append((shared, ("press", n, None), f'press {role} "{name}" {rest}'.strip()))
    keep = sorted(range(len(steps)), key=lambda i: -steps[i][0])[:24]
    return [(steps[i][1], steps[i][2]) for i in sorted(keep)]


def ask(url, model, goal, values, has, texts):
    choice = options(goal, values, has)
    criteria = {f"s{i}": told for i, (_, told) in enumerate(choice, 1)}
    criteria |= {"done": "nothing: the screen says the goal is already reached", "none": "none of these steps helps to reach the goal"}
    screen = [f'{role} "{name}" {rest}'.strip() for role, name, rest in list(has.values())[:60]]
    state = dict(goal=goal, values_to_write=values, screen_text=" | ".join(texts)[:1200], controls=screen)
    q = dict(type="choice", instructions="Choose the next step to reach the goal on this screen. Write every value before sending or saving.", criteria=criteria)
    body = json.dumps(dict(model=model, state=state, questions=dict(next=q))).encode()
    start = time.perf_counter()
    with urllib.request.urlopen(urllib.request.Request(f"{url}/systemone", body, {"Content-Type": "application/json"}), timeout=300) as r:
        got = json.load(r)["answers"]["next"]
    picked = got["choice"]
    step = choice[int(picked[1:]) - 1][0] if picked[1:].isdigit() else picked
    return step, got["probabilities"][picked], time.perf_counter() - start, {s for s, _ in choice}, criteria[picked]


def ask_apart(url, model, goal, values, has, texts):
    """The same in small questions, all in one request: is it done, which value
    goes in each empty field, and which control to press if none does."""
    empty = {n: c for n, c in has.items() if c[0] in WRITTEN and not any(f'"{v}"' in c[2] for v in values) and (c[0] != "field" or not c[2])}
    left = [v for v in values if not any(f'"{v}"' in c[2] for c in has.values())] or values
    press = [(n, c) for n, c in has.items() if c[0] != "field" and "(disabled)" not in c[2] and "(checked)" not in c[2]][:24]
    questions = dict(done=dict(type="noul", instructions="The screen shows that the goal is already reached."))
    if left:
        for n, (role, name, _) in list(empty.items())[:8]:
            criteria = {f"v{i}": f'"{v}"' for i, v in enumerate(left)} | {"no": "none of these values belongs there"}
            questions["f" + n[1:]] = dict(type="choice", instructions=f'Which value belongs in the {role} "{name}"?', criteria=criteria)
    criteria = {f"s{i}": f'press {c[0]} "{c[1]}" {c[2]}'.strip() for i, (_, c) in enumerate(press)} | {"none": "none of them helps"}
    questions["press"] = dict(type="choice", instructions="Which control is to be pressed next to reach the goal?", criteria=criteria)
    screen = [f'{role} "{name}" {rest}'.strip() for role, name, rest in list(has.values())[:60]]
    body = json.dumps(dict(model=model, state=dict(goal=goal, screen_text=" | ".join(texts)[:600], controls=screen), questions=questions)).encode()
    start = time.perf_counter()
    with urllib.request.urlopen(urllib.request.Request(f"{url}/systemone", body, {"Content-Type": "application/json"}), timeout=300) as r:
        got = json.load(r)["answers"]
    took = time.perf_counter() - start
    offered = {("type", n, v) for n in empty for v in left} | {("press", n, None) for n, _ in press}
    fills = [(a["probabilities"][a["choice"]], "#" + k[1:], left[int(a["choice"][1:])]) for k, a in got.items() if k[0] == "f" and a["choice"] != "no"]
    if got["done"]["noul"] > 0.5:
        return "done", got["done"]["noul"], took, offered, "done"
    if fills:
        sure, n, v = max(fills)
        return ("type", n, v), sure, took, offered, f'write "{v}" in "{has[n][1]}"'
    picked = got["press"]["choice"]
    sure = got["press"]["probabilities"][picked]
    return ("none" if picked == "none" else ("press", press[int(picked[1:])][0], None)), sure, took, offered, criteria[picked]


def main():
    if sys.argv[1:2] == ["--here"]:
        return record(sys.argv[3], sys.argv[4:])
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("what", choices=("record", "ask"))
    p.add_argument("screens", type=Path)
    p.add_argument("rest", nargs="*", help="cases to record, or the model to ask")
    p.add_argument("--url", default="http://127.0.0.1:11434/v1")
    p.add_argument("--show", action="store_true", help="tell each wrong answer")
    p.add_argument("--apart", action="store_true", help="small questions in place of one")
    a = p.parse_args()
    put = ask_apart if a.apart else ask
    if a.what == "record":
        if not run.same_source():
            print("the python in use runs another copy of freefall")
            return 2
        return run.on_hidden_desktop(Path(__file__).resolve(), [str(a.screens.resolve()), *a.rest])
    questions = exam([json.loads(x) for x in a.screens.read_text("utf-8").splitlines()])
    for model in a.rest:
        put(a.url, model, *questions[0][1:5])  # loading it is not part of the answer
        got = []
        for kind, *q, right in questions:
            step, sure, took, offered, told = put(a.url, model, *q)
            got.append((kind, step in right, sure, took, right <= {"done", "none"} or bool(right & offered)))
            if a.show and step not in right:
                print(f"  {kind} {sure:.2f} {q[0][:40]!r}: {told[:90]}")
        times = sorted(g[3] for g in got)
        print(f"{model}: {len(got)} decisions, {sum(g[4] for g in got)} with a right one on offer")
        for kind in ("step", "done", "none"):
            of = [g for g in got if g[0] == kind]
            print(f"  {kind}: {sum(g[1] for g in of)}/{len(of)} right")
        for least in (0, 0.5, 0.7, 0.9):
            of = [g for g in got if g[2] >= least]
            print(f"  sure >= {least}: {len(of)}/{len(got)} answers, {sum(g[1] for g in of) / len(of):.0%} right" if of else f"  sure >= {least}: none")
        print(f"  {statistics.median(times):.2f} s median, {times[int(len(times) * 0.95)]:.2f} s p95")
    return 0


if __name__ == "__main__":
    sys.exit(main())
