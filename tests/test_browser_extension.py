"""The browser extension's page script (clients/browser-extension/page.js), in
a real browser without the extension around it. Skipped without Playwright."""

import json
import os
from pathlib import Path

import pytest

sync_api = pytest.importorskip("playwright.sync_api")
ROOT = Path(__file__).parents[1] / "clients/browser-extension"
EXE = next(iter(sorted(Path(os.environ.get("LOCALAPPDATA", "."), "ms-playwright").glob("chromium-*/chrome-win*/chrome.exe"), reverse=True)), None)
HTML = """<!doctype html><title>t</title><style>#over{position:fixed;left:0;top:500px;width:300px;height:60px;background:#fff}</style>
<label>Origen <select id=o><option>Bogotá</option><option>Lima</option><option disabled>Cusco</option><option>Quito</option></select></label>
<label>Nombre <input id=n value="Ana"></label> <label>Clave <input id=p type=password value=secreto></label>
<input id=code autocomplete=one-time-code value=4821 aria-label=Código>
<label><input id=c type=checkbox> Avisos</label> <input id=ro readonly value=x aria-label=Fijo>
<input id=d type=date aria-label=Fecha> <div id=e contenteditable aria-label=Nota>Hola</div>
<button id=b>Guardar</button> <button disabled>Apagado</button> <button style="display:none">Oculto</button>
<div id=host></div><iframe srcdoc="<button onclick='parent.hit=1'>Dentro</button>"></iframe>
<div role=dialog aria-label=x>¿Borrar todo?<button>Sí</button></div>
<button style="position:absolute;left:10px;top:510px">Tapado</button><div id=over>encima</div>
<button style="position:absolute;top:5000px">Lejos</button>
<script>
host.attachShadow({mode:'open'}).innerHTML='<button>Sombra</button>'; window.ev=[];
for (const id of ['o','n','d','e']) for (const t of ['input','change']) document.getElementById(id).addEventListener(t, e => ev.push(id+':'+t));
b.onclick = () => { window.saved = 1; };
</script>"""


@pytest.fixture(scope="module")
def page():
    with sync_api.sync_playwright() as p:
        try:
            browser = p.chromium.launch(executable_path=str(EXE) if EXE else None)
        except sync_api.Error as e:
            pytest.skip(f"no browser: {e}")
        page = browser.new_page(viewport={"width": 900, "height": 700})
        page.set_content(HTML)
        page.wait_for_timeout(200)
        page.evaluate((ROOT / "page.js").read_text("utf-8"))
        yield page
        browser.close()


def look(page):
    snap = page.evaluate("freefallPage.snapshot()")
    return snap, {(n["role"], n.get("name")): n for n in snap["nodes"]}


def act(page, op, snap, node, text="", replace=False):
    return page.evaluate("([o,p,r,t,w]) => freefallPage[o](p,r,t,w)", [op, snap["page"], node["ref"], text, replace])


def test_it_tells_what_can_be_seen_and_no_secret(page):
    snap, by = look(page)
    assert by["combobox", "Origen"]["options"] == ["Bogotá", "Lima", "Quito"]
    assert by["combobox", "Origen"]["value"] == "Bogotá"
    assert by["field", "Nombre"]["value"] == "Ana"
    assert by["button", "Apagado"]["enabled"] is False
    assert by["checkbox", "Avisos"]["value"] == "off"
    assert ("button", "Sombra") in by and ("button", "Dentro") in by
    assert "Borrar todo" in by["button", "Sí"]["dialog"]
    names = {n for _, n in by}
    assert not names & {"Oculto", "Tapado"}
    assert sum(n["role"] == "password" for n in snap["nodes"]) == 2
    assert "secreto" not in json.dumps(snap) and "4821" not in json.dumps(snap)
    assert snap["partial"] is False


def test_it_fills_in_and_the_page_hears_it(page):
    snap, by = look(page)
    page.evaluate("ev.length = 0")
    assert act(page, "set", snap, by["combobox", "Origen"], "lim") == {"ok": True}
    assert act(page, "set", snap, by["field", "Nombre"], " Ruiz") == {"ok": True}
    assert act(page, "set", snap, by["field", "Fecha"], "2026-03-15") == {"ok": True}
    assert act(page, "set", snap, by["field", "Nota"], " a todos") == {"ok": True}
    assert page.evaluate("[o.value, n.value, d.value, e.innerText]") == ["Lima", "Ana Ruiz", "2026-03-15", "Hola a todos"]
    heard = page.evaluate("ev")
    assert {"o:input", "o:change", "n:input", "n:change", "d:change", "e:input"} <= set(heard)
    assert act(page, "press", snap, by["button", "Guardar"]) == {"ok": True}
    page.wait_for_function("window.saved === 1")


def test_what_it_refuses(page):
    snap, by = look(page)
    assert "no such option" in act(page, "set", snap, by["combobox", "Origen"], "Cusco")["error"]
    assert "no such option" in act(page, "set", snap, by["combobox", "Origen"], "")["error"]
    assert "read-only" in act(page, "set", snap, by["field", "Fijo"], "y")["error"]
    assert "did not take" in act(page, "set", snap, by["field", "Fecha"], "15/03")["error"]
    secret = next(n for n in snap["nodes"] if n["role"] == "password")
    assert act(page, "set", snap, secret, "x") == {"error": "secure"}
    assert act(page, "press", snap, by["button", "Apagado"]) == {"error": "element_disabled"}
    assert act(page, "press", {"page": "otra"}, by["button", "Guardar"]) == {"error": "stale_target"}


def test_the_manifest_asks_for_no_more_than_it_uses():
    m = json.loads((ROOT / "manifest.json").read_text("utf-8"))
    assert sorted(m["permissions"]) == ["alarms", "nativeMessaging", "scripting", "tabs"]
    assert "externally_connectable" not in m and "content_scripts" not in m


def test_the_rest_of_the_page_is_told_and_works(page):
    snap, by = look(page)
    far = by["button", "Lejos"]
    assert far["off"] is True and snap["nodes"][-1] == far
    assert not any(n.get("off") for n in snap["nodes"] if n.get("name") != "Lejos")
    page.evaluate("[...document.querySelectorAll('button')].find(b => b.innerText === 'Lejos').onclick = () => { window.far = 1; }")
    assert act(page, "press", snap, far) == {"ok": True}
    page.wait_for_function("window.far === 1 && scrollY > 1000")
    page.evaluate("scrollTo(0, 0)")


def test_what_is_out_of_view_and_covered_is_not_pressed(page):
    snap, by = look(page)
    page.evaluate("document.body.insertAdjacentHTML('beforeend', '<div id=veil style=\"position:fixed;inset:0;background:#0008\"></div>')")
    assert "covers" in act(page, "press", snap, by["button", "Lejos"])["error"]
    page.evaluate("veil.remove(); scrollTo(0, 0)")


def test_a_panel_that_scrolls_by_itself_and_a_closed_menu(page):
    page.evaluate("""document.body.insertAdjacentHTML('afterbegin', `<div id=box>
      <div id=panel style="height:60px;overflow:auto"><button style="display:block;height:50px">Primero</button><button id=last style="display:block;margin-top:200px;height:30px">Último</button></div>
      <div style="height:0;overflow:hidden"><button style="display:block">Plegado</button><p>Texto plegado</p></div></div>`)""")
    page.evaluate("last.onclick = () => { window.lastOne = 1; }")
    snap, by = look(page)
    assert "off" not in by["button", "Primero"] and by["button", "Último"]["off"] is True
    assert not {n for _, n in by} & {"Plegado", "Texto plegado"}
    assert act(page, "press", snap, by["button", "Último"]) == {"ok": True}
    page.wait_for_function("window.lastOne === 1 && panel.scrollTop > 0")
    _, by = look(page)
    assert "off" not in by["button", "Último"] and by["button", "Primero"]["off"] is True
    page.evaluate("box.remove(); scrollTo(0, 0)")
