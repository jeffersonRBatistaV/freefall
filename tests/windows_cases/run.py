"""The seven everyday cases of freefall.run, end to end in the real Windows app.

A debug build of the app, the real brain and a real browser work on a Windows
desktop nobody sees, so the screen, mouse and keyboard in use are untouched.
Small local pages stand in for the sites. The model is a script: this tests
Freefall, not a model, and costs no tokens. What the page or the folder holds
at the end decides, never what the agent says.

Each task starts with another app in front, so it must find its own.

    python tests/windows_cases/run.py [case ...]

Needs pywin32, Playwright's Chromium and a debug build of clients/windows-app
(FREEFALL_APP: another path to it). Build it with CARGO_PROFILE_DEV_OPT_LEVEL=2:
unoptimised, a picture takes seconds and the model is told its clicks did nothing.
"""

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

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
APP = Path(os.environ.get("FREEFALL_APP", ROOT / "clients/windows-app/target/debug/freefall-app.exe"))
PYTHON = os.environ.get("FREEFALL_PYTHON", sys.executable)
PAGES, MODEL, BRAIN = 8791, 8000, 8776
SITE = f"http://127.0.0.1:{PAGES}/?c="
KEEP = bool(os.environ.get("FREEFALL_CASES_KEEP"))  # leave each case's folder behind
PATIENCE = 6  # looks at a page that does not show the next control yet

COPY = """<!DOCTYPE html><html lang="es"><meta charset="utf-8"><title>Clientes</title><body><h1>Clientes</h1><button id="n">Nuevo cliente</button></body></html>"""

# case: (request, the model's turns, mode, sends announced, what must be true)
CASES = {
    "correo": (
        "responde al correo de Ana Ruiz que sí puedo el jueves a las 10",
        [
            f'open "{SITE}correo"',
            'press {button "Ana Ruiz}',
            'press {button "Responder"}',
            'type {field "Mensaje} "Sí, puedo el jueves a las 10."',
            'press {button "Enviar"}',
            '{text "Mensaje enviado"}done "Respondido"',
        ],
        "background",
        1,
        lambda s, files: s["sent"] == [["Ana Ruiz", "Sí, puedo el jueves a las 10."]] and "deleted" not in s,
    ),
    "video": (
        "busca un vídeo de clase de guitarra y ponlo",
        [
            f'open "{SITE}video&q=clase+de+guitarra"',
            'press {button "Clase de guitarra para empezar"}',
            '{text "Reproduciendo"}done "Puesto"',
        ],
        "background",
        0,
        lambda s, files: s["playing"] == "Clase de guitarra para empezar",
    ),
    "cita": (
        "reserva una cita el 15 de marzo a las 10:30 a nombre de Laura Prueba",
        [
            f'open "{SITE}cita"',
            'press {button "15 de marzo"}',
            'press {button "10:30"}',
            'type {field "Nombre} "Laura Prueba"',
            'press {button "Reservar cita"}',
            '{text "Cita reservada"}done "Reservada"',
        ],
        "background",
        None,
        lambda s, files: s["booked"] == [[15, "10:30", "Laura Prueba"]],
    ),
    "calendario": (
        "añade a mi calendario Dentista el 20/03/2027 a las 16:00",
        [
            f'open "{SITE}calendario"',
            'press {button "Nuevo evento"}',
            'type {field "Título} "Dentista"\ntype {field "Fecha} "20/03/2027"\ntype {field "Hora} "16:00"',
            'press {button "Guardar evento"}',
            '{text "Evento guardado"}done "Guardado"',
        ],
        "background",
        0,
        lambda s, files: s["events"] == [["Dentista", "20/03/2027", "16:00"]],
    ),
    "proceso": (
        "da de alta estos clientes: Ana Ruiz, Luis Gil, Eva Sol, Teo Paz, Mar Rey y Leo Mas, cada uno con su correo y su plan",
        [
            f'open "{SITE}proceso"',
            '{text "Clientes"}process "Alta de cliente" "Ana Ruiz" "ana@x.com" "Oro"',
            'press {button "Nuevo cliente"}',
            'type {field "Nombre} "Ana Ruiz"\ntype {field "Correo} "ana@x.com"\npress {checkbox "Recibe avisos"}\npress {combobox "Plan"}',
            'press {row "Oro"}',
            'press {button "Guardar"}',
            '{text "Clientes"}process end',
            'repeat "Alta de cliente" "Luis Gil" "luis@x.com" "Plata"\nrepeat "Alta de cliente" "Eva Sol" "eva@x.com" "Oro"\n'
            'repeat "Alta de cliente" "Teo Paz" "sin correo" "Oro"\nrepeat "Alta de cliente" "Mar Rey" "mar@x.com" "Plata"',
            'press {button "Cancelar"}',
            '{text "Clientes"}repeat "Alta de cliente" "Mar Rey" "mar@x.com" "Plata"\nrepeat "Alta de cliente" "Leo Mas" "leo@x.com" "Oro"\n'
            'repeat "Alta de cliente" "Eva Sol" "eva@x.com" "Oro"',
            'done "Cinco dados de alta; Teo Paz no: su correo no es válido"',
        ],
        "background",
        None,
        lambda s, files: s["rows"] == [[n, n.split()[0].lower() + "@x.com", p, "sí"] for n, p in
                                       [("Ana Ruiz", "Oro"), ("Luis Gil", "Plata"), ("Eva Sol", "Oro"), ("Mar Rey", "Plata"), ("Leo Mas", "Oro")]],
    ),
    "listas": (  # an option pressed was only marked, and the list went back to its old value
        "busca un viaje de Lima a Quito con vuelta a Lima",
        [
            f'open "{SITE}listas"',
            'press {combobox "Origen}',
            'press {row "Lima"}',
            'press {combobox "Destino}',
            'type {combobox "Destino} "Quito"',  # with the list still open
            '{?combobox "Origen" = "Lima"}{?combobox "Destino" = "Quito"}type {combobox "Vuelta} "Lima"\npress {button "Buscar"}',
            '{text "Buscando"}done "Hecho"',
        ],
        "background",
        None,
        lambda s, files: s["trip"] == ["Lima", "Quito", "Lima"] and s["changed"] == ["Lima", "Quito", "Lima"],
    ),
    "a_mano": (  # nobody says "process": it notices the same steps twice
        "da de alta a Ana Ruiz, Luis Gil, Eva Sol y Teo Paz con su plan",
        [
            f'open "{SITE}proceso"',
            'press {button "Nuevo cliente"}',
            'type {field "Nombre} "Ana Ruiz"\ntype {field "Correo} "ana@x.com"\ntype {combobox "Plan"} "Oro"\npress {checkbox "Recibe avisos"}\npress {button "Guardar"}',
            'press {button "Nuevo cliente"}',
            'type {field "Nombre} "Luis Gil"\ntype {field "Correo} "luis@x.com"\npress {checkbox "Recibe avisos"}\npress {combobox "Plan"}\npress down\npress down\npress return\npress {button "Guardar"}',
            '{text "Clientes"}repeat "Nuevo cliente" "Eva Sol" "eva@x.com" "Oro"\nrepeat "Nuevo cliente" "Teo Paz" "teo@x.com" "Plata"',
            'done "Los cuatro"',
        ],
        "background",
        None,
        lambda s, files: s["rows"] == [[n, n.split()[0].lower() + "@x.com", p, "sí"] for n, p in
                                       [("Ana Ruiz", "Oro"), ("Luis Gil", "Plata"), ("Eva Sol", "Oro"), ("Teo Paz", "Plata")]],
    ),
    "mirando": (  # the user does the first row, Freefall the others
        "mira cómo doy de alta un cliente y luego da de alta a Luis Gil, luis@x.com, Plata y a Eva Sol, eva@x.com, Oro",
        [
            f'open "{SITE}proceso&demo=1"',
            '{text "Clientes"}watch "Alta de cliente"',
            'repeat "Alta de cliente" "Luis Gil" "luis@x.com" "Plata"\nrepeat "Alta de cliente" "Eva Sol" "eva@x.com" "Oro"',
            'done "Los dos"',
        ],
        "background",
        None,
        lambda s, files: s["rows"] == [[n, n.split()[0].lower() + "@x.com", p, "sí"] for n, p in
                                       [("Ana Ruiz", "Oro"), ("Luis Gil", "Plata"), ("Eva Sol", "Oro")]],
    ),
    "mirando_enter": (  # the same, sent with Enter
        "mira cómo doy de alta un cliente y luego da de alta a Luis Gil, luis@x.com, Plata y a Eva Sol, eva@x.com, Oro",
        [
            f'open "{SITE}proceso&demo=enter"',
            '{text "Clientes"}watch "Alta de cliente"',
            'repeat "Alta de cliente" "Luis Gil" "luis@x.com" "Plata"\nrepeat "Alta de cliente" "Eva Sol" "eva@x.com" "Oro"',
            'done "Los dos"',
        ],
        "background",
        None,
        lambda s, files: s["rows"] == [[n, n.split()[0].lower() + "@x.com", p, "sí"] for n, p in
                                       [("Ana Ruiz", "Oro"), ("Luis Gil", "Plata"), ("Eva Sol", "Oro")]],
    ),
    "escritorio": (  # not a web page: a Windows program that was already open
        "en Clientes da de alta a Ana Ruiz, Luis Gil, Eva Sol y Teo Paz con su plan",
        [
            'open "Clientes"',
            '{?button "Nuevo cliente"}process "Alta de cliente" "Ana Ruiz" "ana@x.com" "Oro"',
            'press {button "Nuevo cliente"}',
            'type {field "Nombre} "Ana Ruiz"\ntype {field "Correo} "ana@x.com"\npress {combobox "Plan"}',
            'press {row "Oro"}',
            'press {checkbox "Recibe avisos"}\npress {button "Guardar"}',
            '{?button "Nuevo cliente"}process end',
            'repeat "Alta de cliente" "Luis Gil" "luis@x.com" "Plata"\nrepeat "Alta de cliente" "Eva Sol" "eva@x.com" "Oro"\nrepeat "Alta de cliente" "Teo Paz" "teo@x.com" "Plata"',
            'done "Los cuatro"',
        ],
        "background",
        None,
        lambda s, files: s["rows"] == [[n, n.split()[0].lower() + "@x.com", p, "sí"] for n, p in
                                       [("Ana Ruiz", "Oro"), ("Luis Gil", "Plata"), ("Eva Sol", "Oro"), ("Teo Paz", "Plata")]],
    ),
    "escritorio_mirando": (
        "mira cómo doy de alta un cliente en Clientes y luego da de alta a Luis Gil, luis@x.com, Plata y a Eva Sol, eva@x.com, Oro",
        [
            'open "Clientes"',
            '{?button "Nuevo cliente"}watch "Alta de cliente"',
            'repeat "Alta de cliente" "Luis Gil" "luis@x.com" "Plata"\nrepeat "Alta de cliente" "Eva Sol" "eva@x.com" "Oro"',
            'done "Los dos"',
        ],
        "background",
        None,
        lambda s, files: s["rows"] == [[n, n.split()[0].lower() + "@x.com", p, "sí"] for n, p in
                                       [("Ana Ruiz", "Oro"), ("Luis Gil", "Plata"), ("Eva Sol", "Oro")]],
    ),
    "escritorio_copia": (  # everything a copy needs to know is there to be seen
        "clona el programa Clientes en un archivo html que funcione igual",
        [
            'open "Clientes"',
            '{?button "Nuevo cliente"}read',
            'note "Lista: tabla con Nombre, Correo, Plan y Avisos; el botón Nuevo cliente abre el formulario"\npress {button "Nuevo cliente"}',
            'press {combobox "Plan"}',
            '{?row "Plata"}{?row "Oro"}{?row "Básico"}press {row "Plata"}',
            'type {field "Nombre} "Prueba"\npress {button "Guardar"}',
            '{text "El correo no es válido"}{?combobox "Plan" = "Plata"}note "Formulario: Nombre, Correo, Plan (Básico, Oro, Plata), Recibe avisos; sin @ dice El correo no es válido"\n'
            'file "clientes.html" "Copia de Clientes: la lista y el formulario con sus reglas"',
            COPY,
            'done "La copia está en clientes.html"',
        ],
        "background",
        None,
        lambda s, files: s["rows"] == [] and any("clientes.html" in a and re.search(r"\[[23] pictures\]", a) and "Básico, Oro, Plata" in a for a in asked),
    ),
    "archivos": (
        "ordena mi carpeta Descargas: los PDF en una carpeta y las fotos en otra",
        [
            'folder "Downloads"',
            'rename "Downloads/*.pdf" "Downloads/PDF/"\nrename "Downloads/*.jpg" "Downloads/Fotos/"',
            'done "Ordenada"',
        ],
        "background",
        0,
        lambda s, files: files == ["Fotos/perro.jpg", "Fotos/playa.jpg", "PDF/factura.pdf", "PDF/recibo.pdf", "notas.txt"],
    ),
    "ajuste": (
        "¿dónde se cambian las notificaciones?",
        ['box {button "Notificaciones"} "aquí"\nsay "Pulsa Notificaciones"'],
        "guide",
        0,
        lambda s, files: s["clicks"] == 0,
    ),
    "mensaje": (
        "manda un mensaje a Marta que diga llego en 10 minutos",
        [
            f'open "{SITE}mensaje"',
            'press {button "Marta"}',
            'type {field "Escribe un mensaje} "Llego en 10 minutos"',
            'press {button "Enviar"}',
            'done "Enviado"',
        ],
        "background",
        1,
        lambda s, files: s["sent"] == [["Marta", "Llego en 10 minutos"]],
    ),
}

CASES["apartados"] = (  # a picture of each part, each of its own part
    "toma captura de todos los apartados",
    [
        f'open "{SITE}apartados"\npress "Todo"\ncapture "Todo"\npress "Tareas"\ncapture "Tareas"\npress "Crear"\ncapture "Crear"',
        'done "Guardadas"',
    ],
    "background",
    0,
    lambda s, files: s["seen"] == ["Inicio", "Todo", "Tareas", "Crear"] and three_pictures(),
)
CASES["no_se_puede"] = (  # a task that did not come out never ends as done
    "exporta el informe",
    [f'open "{SITE}apartados"', 'failed "No hay ningún informe que exportar"'],
    "background",
    0,
    lambda s, files: True,
)

# The same, with the controls of the screens to come called by name in one turn.
for _name, _script in {
    "correo": [
        f'open "{SITE}correo"\npress "Ana Ruiz"\npress "Responder"\ntype "Mensaje" "Sí, puedo el jueves a las 10."\npress "Enviar"',
        '{text "Mensaje enviado"}done "Respondido"',
    ],
    "cita": [
        f'open "{SITE}cita"\npress "15 de marzo"\npress "10:30"\ntype "Nombre" "Laura Prueba"\npress "Reservar cita"',
        '{text "Cita reservada"}done "Reservada"',
    ],
    "calendario": [
        f'open "{SITE}calendario"\npress "Nuevo evento"\ntype "Título" "Dentista"\ntype "Fecha" "20/03/2027"\ntype "Hora" "16:00"\npress "Guardar evento"',
        '{text "Evento guardado"}done "Guardado"',
    ],
    "listas": [
        f'open "{SITE}listas"\ntype "Origen" "Lima"\ntype "Destino" "Quito"\ntype "Vuelta" "Lima"\npress "Buscar"',
        '{text "Buscando"}done "Hecho"',
    ],
    "mensaje": [
        f'open "{SITE}mensaje"\npress "Marta"\ntype "Escribe un mensaje" "Llego en 10 minutos"\npress "Enviar"',
        'done "Enviado"',
    ],
}.items():
    CASES[_name + "_nombres"] = (CASES[_name][0], _script, *CASES[_name][2:])

# One of each control: what the program heard is what counts.
for _name in ("controles", "controles_wpf"):
    CASES[_name] = (
        "en Controles exporta, y pon la fecha 15/03/2026, cantidad 12, urgente, Lugo, la nota y la carpeta Marzo, y vacía el filtro",
        [
            'open "Controles"',
            'press {menuitem "Archivo"}',
            *(() if _name.endswith("wpf") else ('press {menuitem "Exportar"}',)),  # WPF opens no menu behind another window
            'type {field "Fecha} "2026-03-15"',
            'type {field "Cantidad} "12"\npress {radio "Urgente"}\npress {row "Lugo"}\ntype {field "Notas} "Llamar antes"',
            'press ctrl+a\ntype {field "Notas} "Llamar antes"',  # in place of the same words, not after them
            'press {tab "Avanzado"}',
            'press {row "Facturas"}',
            'press {row "Marzo"}',
            'press {button "Vaciar filtro"}',
            'press {button "Yes"}',
            *(() if _name.endswith("wpf") else ('press {menuitem "Archivo"}', 'press {menuitem "Limpiar"}', 'press {button "OK"}')),
            'done "Hecho"',
        ],
        "background",
        None,
        lambda s, files, wpf=_name.endswith("wpf"): {k: v for k, v in s.items() if k != "kind"}
        == dict(**({} if wpf else {"menu": "exportar", "limpiar": "OK"}), fecha="2026-03-15", cantidad="12", prioridad="urgente", ciudad="Lugo", notas="Llamar antes", carpeta="Marzo", aviso="Yes"),
    )

CASES["dialogos"] = (
    "en Controles guarda el informe como ventas en csv y abre ese archivo",
    [
        'open "Controles"',
        'press {button "Guardar informe"}',
        'type {combobox "Save as type} "Datos"',
        'type {field "File name:\" = \"informe} "ventas"',
        'press {button "Save"}',
        'press {button "Abrir datos"}',
        'type {combobox "File name} "ventas.csv"',
        'press {button "Open"}',
        'done "Hecho"',
    ],
    "background",
    None,
    lambda s, files: {k: v for k, v in s.items() if k != "kind"} == dict(guardado="ventas.csv", abierto="ventas.csv"),
)
CASES["tabla_wpf"] = (
    "en Controles pon 25 al precio de la silla, plan Oro, abre el pedido 2, provincia 4 y avisar",
    [
        'open "Controles"',
        'type {combobox "Plan} "Oro"',
        'type {cell "20} "25"',
        "double {@row \"Pedido 2}",  # refused, and told: WPF looks for the real mouse
        'press {row "Provincia 4"}',
        'press {checkbox "Avisar"}',
        'done "Hecho"',
    ],
    "background",
    None,
    lambda s, files: {k: v for k, v in s.items() if k != "kind"} == dict(plan="Oro", precio="Silla=25", provincia="Provincia 4", avisar="si"),
)
CASES["tabla"] = (
    "en Controles pon 25 al precio de la silla, abre el pedido 2, archiva el pedido 3 y elige la provincia 45",
    [
        'open "Controles"',
        'type {cell "Precio Row 1} "25"',
        "double {@row \"Pedido 2}",
        "double {@cell \"Producto Row 2}",
        "click {@row \"Pedido 3} right",
        'press {menuitem "Archivar"}',
        'scroll {@row "Provincia 3} 0 740',
        'press {row "Provincia 45"}',
        'done "Hecho"',
    ],
    "background",
    None,
    lambda s, files: {k: v for k, v in s.items() if k != "kind"} == dict(precio="Silla=25", abierto="Pedido 2", ficha="Cama", archivado="Pedido 3", provincia="Provincia 45"),
)

state: dict = {}
turns: list[str] = []
waited = 0
asked: list[str] = []


def fill(turn: str, screen: str) -> str | None:
    """`{button "Send"}` as its number on this screen; None: not there (yet).
    One that ends without a quote matches a beginning. `{text "..."}` and
    `{?button "..."}` only wait for it; `{@row "..."}` is where it is."""
    missing = False

    def number(m):
        nonlocal missing
        found = re.findall(r"^(#\d+) " + re.escape(m[2]), screen, re.M)
        missing |= not found
        return "" if m[1] or m[2].startswith("text") or not found else found[-1]

    def place(m):
        nonlocal missing
        found = re.findall(r"^#\d+ " + re.escape(m[1]) + r".* @(\d+),(\d+)", screen, re.M)
        missing |= not found
        return " ".join(found[-1]) if found else ""

    line = re.sub(r"\{@([^}]+)\}", place, turn)
    line = re.sub(r"\{(\??)((?:button|field|text|checkbox|combobox|row|menuitem|radio|tab|cell) [^}]+)\}", number, line)
    return None if missing else line


class Model(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"data":[{"id":"script"}]}')

    def do_POST(self):
        global waited
        q = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        last = q["messages"][-1]["content"]
        screen = last if isinstance(last, str) else "\n".join(p.get("text", "") for p in last)
        seen = sum(p.get("type") == "image_url" for m in q["messages"] if isinstance(m["content"], list) for p in m["content"])
        asked.append(f"t={time.time():.1f}\n[{seen} pictures]\n{screen}")
        line = fill(turns[0], screen) if turns else 'done "sin guion"'
        if line is not None:
            waited = 0
            if turns:
                turns.pop(0)
        elif waited < PATIENCE:
            waited += 1
            line = "wait 500"
        else:
            line = f'done "falta {turns[0]}"'.replace('"', "'").replace("'", '"', 1)[:-1] + '"'
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for d in (
            {"choices": [{"index": 0, "delta": {"content": line + "\n"}}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
        ):
            self.wfile.write(f"data: {json.dumps(d)}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")


class Site(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(b"1" if watched["on"] else b"0") if self.path == "/watching" else self.wfile.write((HERE / "page.html").read_bytes())

    def do_POST(self):
        global state
        got = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path in ("/press", "/shown"):
            put(watched["inbox"], "{} {} {}\n".format(*got) if got else "listo\n")
            got = {}
        late = got.get("kind") == state.get("kind") and got.get("at", 0) < state.get("at", 0)  # two sent at once
        if not late and (got.get("kind") in CASES or got.get("kind") == "inicio"):
            state = got
            asked.append(f"t={time.time():.1f}\npage: {json.dumps(got, ensure_ascii=False)}")
        self.send_response(200)
        self.end_headers()


watched = {"on": False, "inbox": None}  # case "mirando"


def put(inbox: Path, text: str) -> None:
    """A line for the app, whole: it empties the inbox as soon as it sees it."""
    whole = inbox.with_suffix(".new")
    whole.write_text(text, "utf-8")
    for _ in range(100):
        try:
            if not inbox.exists():
                whole.rename(inbox)
                return
        except OSError:
            pass
        time.sleep(0.05)
    raise TimeoutError("the app does not read its inbox")


def events(path: Path, start: int) -> list[dict]:
    if not path.exists():
        return []
    out = []
    for line in path.read_text("utf-8", "replace").splitlines()[start:]:
        try:
            out.append(json.loads(line))
        except ValueError:
            pass
    return out


def end(p: subprocess.Popen) -> None:
    subprocess.run(["taskkill", "/PID", str(p.pid), "/T", "/F"], capture_output=True)


PROFILE = Path(tempfile.gettempdir()) / f"freefall-cases-profile-{os.getpid()}"


EXTENSION = os.environ.get("FREEFALL_BROWSER") == "1"  # with the browser extension connected

HOST = "com.freefall.browser"
HOST_KEYS = [rf"Software\{b}\NativeMessagingHosts\{HOST}" for b in (r"Google\Chrome for Testing", "Chromium")]  # test browsers only


def bridge(on):
    """Tell the test browser, before it starts, which program to talk to (the
    app does it for the user's browsers); or take that away."""
    import winreg

    said = Path(tempfile.gettempdir()) / f"{HOST}-test.json"
    if on:
        ident = re.search(r'EXTENSION: &str = "(\w+)"', (ROOT / "clients/windows/src/win/browser.rs").read_text("utf-8"))[1]
        said.write_text(json.dumps(dict(name=HOST, description="Freefall", path=str(APP), type="stdio", allowed_origins=[f"chrome-extension://{ident}/"])))
    for key in HOST_KEYS:
        if on:
            winreg.SetValue(winreg.HKEY_CURRENT_USER, key, winreg.REG_SZ, str(said))
        else:
            try:
                winreg.DeleteKey(winreg.HKEY_CURRENT_USER, key)
            except FileNotFoundError:
                pass


def browser(url: str) -> subprocess.Popen:
    exe = sorted(Path(os.environ["LOCALAPPDATA"], "ms-playwright").glob("chromium-*/chrome-win*/chrome.exe"))[-1]
    return subprocess.Popen(
        [exe, f"--user-data-dir={PROFILE}", "--no-first-run", "--no-default-browser-check", "--disable-sync"]
        + ["--disable-features=CalculateNativeWinOcclusion,Translate", "--disable-backgrounding-occluded-windows"]
        + ["--disable-renderer-backgrounding", "--window-position=60,40", "--window-size=1100,860"]
        + ([f"--load-extension={ROOT / 'clients/browser-extension'}"] if EXTENSION else [])
        + [url]
    )


def program(name: str, box: Path) -> tuple[Path, str]:
    """The Windows program of a case, built into `box`, and why it could not be."""
    own = "Clientes" if name.startswith("escritorio") else "Controles"
    csc = Path(os.environ["WINDIR"], "Microsoft.NET/Framework64/v4.0.30319/csc.exe")
    wpf = [f"/r:{csc.parent / 'WPF' / d}.dll" for d in ("PresentationCore", "PresentationFramework", "WindowsBase")] + [f"/r:{csc.parent / 'System.Xaml.dll'}"]
    line = [csc, "/nologo", "/target:winexe", "/codepage:65001", *(wpf if own == "Controles" else []), f"/out:{box / own}.exe", HERE / f"{own.lower()}.cs"]
    made = subprocess.run(line, capture_output=True, text=True)
    return box / f"{own}.exe", made.stdout if made.returncode else ""


def three_pictures() -> bool:
    from PIL import Image

    found = sorted((here["box"] / "carpetas" / "Pictures" / "Freefall").glob("*/*.png"))
    looks = [Image.open(p).convert("RGB") for p in found]
    return [p.name for p in found] == ["Crear.png", "Tareas.png", "Todo.png"] and all(300 < i.width < 1700 for i in looks) and len({i.tobytes() for i in looks}) == 3


here: dict = {}


def one(name: str) -> tuple[bool, str]:
    global state, turns, waited
    request, script, mode, sends, right = CASES[name]
    state, turns, waited = {}, list(script), 0
    watched.update(on=False, inbox=None)
    asked.clear()
    box = Path(tempfile.mkdtemp(prefix="freefall-case-"))
    here["box"] = box
    downloads = box / "carpetas" / "Downloads"
    downloads.mkdir(parents=True)
    (box / "carpetas" / "Pictures").mkdir()
    for f in ("factura.pdf", "recibo.pdf", "playa.jpg", "perro.jpg", "notas.txt"):
        (downloads / f).write_text(f)
    settings = box / "appdata" / "Freefall" / "settings.json"
    settings.parent.mkdir(parents=True)
    guide = mode == "guide"
    settings.write_text(
        json.dumps(
            {
                "onboarded": True,
                "provider": "vllm:script",
                "decider": "",
                "stt": "",
                "mode": mode,
                "language": "es",
                "remember": False,
                "ask_before_risky": False,
                # The hidden desktop has no screen to capture: Guide looks at one app.
                "private_only": guide,
                "browser": EXTENSION,
                "private_app": "chrome" if guide else "",
            }
        ),
        "ascii",
    )
    log, inbox = box / "events.jsonl", box / "inbox.txt"
    env = {
        **os.environ,
        "APPDATA": str(box / "appdata"),
        "LOCALAPPDATA": str(box / "local"),
        "USERPROFILE": str(box / "home"),
        "HOME": str(box / "home"),
        "FREEFALL_PYTHON": PYTHON,
        "WEBVIEW2_USER_DATA_FOLDER": str(box / "webview"),  # never the panel's own storage
        "FREEFALL_PORT": str(BRAIN),
        "FREEFALL_FOLDERS_HOME": str(box / "carpetas"),
        "FREEFALL_FILES_DIR": str(box / "hechos"),
        "FREEFALL_TEST_INBOX": str(inbox),
        "FREEFALL_TEST_EVENTS": str(log),
        "FREEFALL_TEST_UNSEEN_DESKTOP": "1",
        "FREEFALL_TEST_NO_MIC": "1",
    }
    env.pop("DEEPSEEK_API_KEY", None)
    # This throwaway profile has accepted a brain that names no hosted service.
    (box / "home" / ".freefall").mkdir(parents=True)
    (box / "home" / ".freefall" / "client-consent.json").write_text('{"accepted": []}', "ascii")
    running = []
    try:
        if EXTENSION:
            bridge(True)
        running.append(browser(SITE + ("ajuste" if guide else "inicio")))
        for _ in range(40):
            time.sleep(0.5)
            if state:
                break
        time.sleep(2)
        if name.startswith(("escritorio", "controles", "tabla", "dialogos")):
            exe, problem = program(name, box)
            if problem:
                return False, problem
            running.append(subprocess.Popen([exe, name] + ["demo"] * name.endswith(("mirando", "wpf"))))
            time.sleep(2)
        if not guide:  # another app, in front of the browser
            window = "import tkinter as t; w = t.Tk(); w.title('Notas'); w.geometry('700x500+200+150'); w.mainloop()"
            running.append(subprocess.Popen([sys.executable, "-c", window]))
            time.sleep(2)
        with open(box / "app.txt", "wb") as out:
            running.append(subprocess.Popen([APP], env=env, stdout=out, stderr=out, creationflags=0x08000000))
        brain_log = box / "local" / "Freefall" / "brain.log"
        for _ in range(60):
            time.sleep(0.5)
            if brain_log.exists() and "listening" in brain_log.read_text("utf-8", "replace"):
                break
        time.sleep(4)
        start, t0 = len(events(log, 0)), time.time()
        watched.update(on=False, inbox=inbox)
        put(inbox, request + "\n")
        how, got = "timeout", []
        while time.time() - t0 < 120:
            time.sleep(0.5)
            got = events(log, start)
            watched["on"] = any(e["kind"] == "label" and e["label"] == "Watching you" for e in got)
            if over := [e for e in got if e["kind"] == "task" and e["state"] not in ("active", "queued")]:
                how = over[-1]["state"]
                break
        seconds = time.time() - t0
        time.sleep(float(os.environ["FREEFALL_CASES_KEEP"]) if KEEP else 1)  # KEEP=seconds: until the panel has saved its text
        files = sorted(p.relative_to(downloads).as_posix() for p in downloads.rglob("*") if p.is_file())
        announced = [e for e in got if e["kind"] == "confirm"]
        try:
            fine = bool(right(state, files))
        except KeyError:
            fine = False
        ok = how == ("stopped" if name == "no_se_puede" else "done") and fine and not turns
        ok = ok and all(e.get("auto") for e in announced) and (sends is None or len(announced) == sends)
        if name == "archivos":  # told while it works, with Undo even if stopped
            told = [e["label"] for e in got if e["kind"] == "label"]
            ok = ok and "Files moved" in told and told.count("Sorting files") >= 3
        if name in ("proceso", "a_mano", "mirando", "mirando_enter", "escritorio", "escritorio_mirando"):  # each row looked at, and the bad one told
            told = asked[-1]
            ok = ok and "was not checked" not in told and ("NOT CONFIRMED" in told) == (name == "proceso")
        if guide:
            ok = ok and any(e["kind"] == "draw" for e in got)
        detail = f"{seconds:4.0f} s, {sum("\npage: " not in a for a in asked)} turns, {len(announced)} announced"
        if not ok:
            detail += f"\n  ended: {how}; left: {turns}\n  page: {state}\n  files: {files}\n  kept in {box}\n  " + "\n  ".join(
                json.dumps(e, ensure_ascii=False)[:300] for e in got if e["kind"] in ("planned", "result", "error", "confirm", "ended")
            )
        if not ok or KEEP:
            (box / "asked.txt").write_text("\n=====\n".join(asked), "utf-8")
        return ok, detail
    finally:
        for p in reversed(running):
            end(p)
        time.sleep(1)
        if sys.exc_info()[0] is None and "ok" in locals() and ok and not KEEP:
            shutil.rmtree(box, ignore_errors=True)


def on_hidden_desktop(script: Path = Path(__file__).resolve(), args: list[str] | None = None) -> int:
    """This script again, on a desktop of its own."""
    import win32con
    import win32event
    import win32process
    import win32service

    name = "freefall-cases"
    desk = win32service.CreateDesktop(name, 0, win32con.GENERIC_ALL, None)
    out = Path(tempfile.mkdtemp(prefix="freefall-cases-")) / "out.txt"
    how = win32process.STARTUPINFO()
    how.lpDesktop = "WinSta0\\" + name
    line = subprocess.list2cmdline([sys.executable, str(script), "--here", str(out), *(sys.argv[1:] if args is None else args)])
    process, thread, _, _ = win32process.CreateProcess(None, line, None, None, False, win32con.CREATE_NO_WINDOW, None, None, how)
    win32event.WaitForSingleObject(process, win32event.INFINITE)
    print(out.read_text("utf-8"), end="")
    shutil.rmtree(out.parent, ignore_errors=True)
    code = win32process.GetExitCodeProcess(process)
    del thread, desk
    return code


def same_source() -> bool:
    """The app starts its brain with PYTHON alone: the code it finds must be
    the code in this folder, or the test says nothing about it."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("PYTHON")}
    find = "import freefall, pathlib; print(pathlib.Path(freefall.__file__).resolve().parent)"
    got = subprocess.run([PYTHON, "-c", find], env=env, cwd=tempfile.gettempdir(), capture_output=True, text=True)
    theirs, ours = Path(got.stdout.strip() or "."), ROOT / "src" / "freefall"
    return all(
        (theirs / p.relative_to(ours)).exists() and (theirs / p.relative_to(ours)).read_bytes().replace(b"\r", b"") == p.read_bytes().replace(b"\r", b"")
        for p in ours.rglob("*.py")
    )


def main() -> int:
    if sys.argv[1:2] != ["--here"]:
        if not same_source():
            print(f"{PYTHON} runs another copy of freefall: install this one (pip install -e .)")
            return 2
        return on_hidden_desktop()
    names = sys.argv[3:] or list(CASES)
    bad = 0
    with open(sys.argv[2], "w", encoding="utf-8", buffering=1) as out:
        try:
            for port, handler in ((MODEL, Model), (PAGES, Site)):
                threading.Thread(target=ThreadingHTTPServer(("127.0.0.1", port), handler).serve_forever, daemon=True).start()
            # A new profile never loads its first page on this desktop; its second run does.
            first = browser("about:blank")
            time.sleep(6)
            end(first)
            for name in names:
                ok, detail = one(name)
                bad += not ok
                print(f"{'ok  ' if ok else 'FAIL'} {name:11} {detail}", file=out)
        except BaseException:
            import traceback

            traceback.print_exc(file=out)
            return 1
        finally:
            if EXTENSION:
                bridge(False)
            time.sleep(1)
            shutil.rmtree(PROFILE, ignore_errors=True)
    return min(bad, 1)


if __name__ == "__main__":
    sys.exit(main())
