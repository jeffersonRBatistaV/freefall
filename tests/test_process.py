"""The first row taught, the others repeated (tasks/process.py). End to end in tests/windows_cases, case `proceso`."""

import asyncio

import pytest

from freefall.commands import Command, Rejected, parse_line
from freefall.learned import Learned
from freefall.tasks.process import ByHand, Process, ProcessError, Shown, Teaching, fill, find, mark, step_of
from test_brain import make

ROW = ["Ana Ruiz", "ana@x.com", "3"]
NAME = {"role": "field", "title": "Nombre", "value": ""}
MAIL = {"role": "AXTextField", "title": "Correo"}
TICK = {"role": "AXCheckBox", "title": "Avisos", "value": "off"}
THREE = {"role": "AXRow", "title": "3"}
SAVE = {"role": "AXButton", "title": "Guardar"}
TABLE = dict(enumerate([NAME, MAIL, TICK, THREE, SAVE], 1))


def ran(verb, el=None, **args):
    return Command(verb, {**args, "element": el}, f"{verb}", 0)


def taught(after="Clientes\nAna Ruiz | ana@x.com | 3 | 30,00 €"):
    t = Teaching("Alta", list(ROW), "Clientes")
    t.saw(ran("el_type", NAME, text="Ana Ruiz"), NAME, TABLE)
    t.saw(ran("el_type", MAIL, text="ana@x.com"), MAIL, TABLE)
    t.saw(ran("el_press", TICK), TICK, TABLE)
    t.saw(ran("el_press", THREE), THREE, TABLE)
    t.looked("Nuevo\nClientes")
    t.saw(ran("el_press", SAVE), SAVE, TABLE)
    return t.finish(after)


def test_the_lines():
    assert parse_line('process "Alta" "Ana Ruiz" "a@x.com"').args == {"name": "Alta", "values": ["Ana Ruiz", "a@x.com"]}
    assert parse_line("process end").args == {"name": "", "values": []}
    assert parse_line('repeat "Alta" "Di \\"no\\"" "b"').args["values"] == ['Di "no"', "b"]
    assert isinstance(parse_line('repeat "Alta"'), Rejected)
    assert parse_line("Repeat the first step") is None and parse_line("Process the orders") is None


def test_a_value_is_taken_out_whole_and_never_from_inside_a_word():
    values = ["Ana", "3"]
    assert fill(mark("Hola Ana, Anabel", values), ["Luis", "7"]) == "Hola Luis, Anabel"
    assert mark("Paso 3 de 3", values) == "Paso 3 de 3" and fill(mark("3", values), ["Luis", "7"]) == "7"


def test_the_first_row_becomes_a_process_without_its_values():
    p = taught()
    assert p.fields == ["Nombre", "Correo", "value 3"]
    assert p.line() == 'repeat "Alta" "Nombre" "Correo" "value 3"'
    assert not any(v in p.payload() or v in p.describe() for v in ("Ana", "ana@x.com"))
    assert p.steps[2]["was"] == "off" and p.proof["at"] == 4
    seven = {"role": "AXRow", "title": "7"}
    assert find(p.steps[3], ["L", "l@x", "7"], {1: THREE, 2: seven}) == (2, seven)
    assert find(p.steps[4], ROW, {1: SAVE, 2: SAVE}) is None  # two now: it cannot tell which


def test_a_row_is_right_when_the_window_shows_it_as_it_did_the_first():
    p, row = taught(), ["Luis", "l@x.com", "7"]
    before = "Clientes\nAna Ruiz | ana@x.com | 3 | 30,00 €"
    assert p.confirmed(before, before + "\nLuis | l@x.com | 7 | 70,00 €", row) is True
    assert p.confirmed(before, before + "\nEl correo no es válido", row) is False
    assert p.confirmed(before, before + "\nLuis | l@x.com | 17 | 70,00 €", row) is False
    said = taught("Clientes\nGuardado con el número 12")
    assert said.confirmed("Clientes", "Clientes\nGuardado con el número 13", row) is True
    assert said.confirmed("Clientes", "Clientes\nNo se pudo guardar", row) is False
    assert taught("Clientes").confirmed("a", "b", row) is None


def test_what_cannot_be_repeated_says_why():
    with pytest.raises(ProcessError, match="same"):
        Teaching("x", ["a", "a"], "")
    t = Teaching("x", ["Ana"], "")
    t.saw(ran("click", x=1, y=2), None, {})
    with pytest.raises(ProcessError, match="control with a name"):
        t.finish("")
    t = Teaching("x", ["Ana", "Oro"], "")
    t.saw(ran("el_type", NAME, text="Ana"), NAME, TABLE)
    with pytest.raises(ProcessError, match="Oro"):
        t.finish("")


def test_it_is_kept_beside_its_skill_and_goes_with_it(tmp_path):
    kept = Learned(str(tmp_path))
    made = kept.keep_process(taught(), "chrome")
    assert Learned(str(tmp_path)).processes()["alta"] == taught()
    assert kept.keep_process(taught(), "chrome")["id"] == made["id"] and len(kept.skills()) == 1
    path = tmp_path / "skills" / made["id"] / "process.json"
    path.write_text(path.read_text("utf-8").replace('"press"', '"run"'), "utf-8")
    assert Process.read(path) is None and kept.processes() == {}


def test_a_row_never_goes_out_twice_and_an_unknown_process_says_so():
    brain, provider, _, _ = make(['repeat "Alta" "Ana Ruiz" "ana@x.com" "3"\nrepeat "Baja" "x"', 'done "ok"'], max_turns=3, dry_run=False)
    brain.processes = {"alta": taught()}
    brain._rows.add(("alta", *ROW))
    asyncio.run(brain.run("da de alta a Ana"))
    told = provider.calls[1]["messages"][-1].content
    assert "already sent in this task" in told and 'no process "Baja" (there is "Alta")' in told


def test_two_rows_by_hand_are_noticed():
    new = {"role": "AXButton", "title": "Nuevo"}
    by = ByHand()

    def row(name, plan, first=None):
        by.saw(step_of(ran("el_press", first or new), first or new, TABLE), False)
        by.saw(step_of(ran("wait", ms=9), None, {}), False)
        by.saw(step_of(ran("el_type", NAME, text=name), NAME, TABLE), False)
        by.saw(step_of(Command("type", {"text": plan}, "", 0), None, {}), False)
        by.before = "lista"
        by.saw(step_of(ran("el_press", SAVE), SAVE, TABLE), True)

    row("Ana", "Oro", first=THREE)
    row("Luis", "Oro")
    assert by.twice is None  # the first one began in another way
    row("Eva", 'Pl "2"')
    p, rows = by.learn('lista\nEva | Pl "2"')
    assert rows == [["Luis", "Oro"], ["Eva", 'Pl "2"']] and p.fields == ["Nombre", "text"] and p.name == "Nuevo"
    assert p.steps[2] == {"do": "line", "line": 'type "\ue0001\ue001"'} and p.proof == {"at": 3, "values": [0, 1], "lines": []}
    assert by.twice is None and by.learn("") is None


def test_a_password_is_never_kept():
    secret = {"role": "AXSecureTextField", "title": "Clave"}
    assert step_of(ran("el_type", secret, text="hunter2"), secret, {1: secret}) is None


def test_the_same_form_filled_in_another_way_is_the_same():
    plan = {"role": "AXComboBox", "title": "Plan", "value": "Básico"}
    line = lambda t: {"do": "line", "line": t}
    press = lambda el: step_of(ran("el_press", el), el, {1: el})
    typed = lambda el, t: step_of(ran("el_type", el, text=t), el, {1: el})
    rows = [
        [press(plan), line("press down"), line("press return"), press(TICK), typed(NAME, "Ana")],
        [press(NAME), line('type "Luis"'), press(plan), press({"role": "AXRow", "title": "Plata"}), press(TICK)],
        [typed(NAME, "Eva"), press(TICK), typed(plan, "Oro")],
    ]
    by = ByHand()
    for n, row in enumerate(rows):
        for s in row:
            by.saw(s, False)
        by.now = {1: {**plan, "value": "Oro"}}
        by.saw(press(SAVE), True)
        assert (by.twice is not None) == (n > 0)
        if n:
            p, got = by.learn("")
            assert p.fields == (["Nombre", "Plan"]) and got[0] == [["Ana", "Oro"], ["Luis", "Plata"]][n - 1]


def test_a_row_the_user_does_is_learned_from_what_the_fields_hold():
    new, plan = {"role": "AXButton", "title": "Nuevo"}, {"role": "AXComboBox", "title": "Plan", "value": "Básico"}
    bar = {"role": "AXTextField", "title": "Address and search bar", "value": "a.com/1"}
    secret = {"role": "AXSecureTextField", "title": "Clave"}
    form = lambda n, p, on: {1: {**NAME, "value": n}, 2: {**plan, "value": p}, 3: {**TICK, "value": on}, 4: SAVE, 5: bar, 6: secret}
    s = Shown()
    s.look({1: new, 5: bar})
    s.pressed(new, {1: new, 5: bar})
    for n, p, on in (("", "Básico", "off"), ("An", "Básico", "off"), ("Ana", "Básico", "off"), ("Ana", "Oro", "off")):
        s.look({**form(n, p, on), 5: {**bar, "value": "a.com/2"}})
    s.text = "lista"
    s.pressed(SAVE, form("Ana", "Oro", "on"))  # the tick came with the press
    s.look({1: new})
    p, values = s.finish("Alta", "lista\nAna | Oro")
    assert values == ["Ana", "Oro"] and p.fields == ["Nombre", "Plan"]
    assert [(x["do"], x["label"]) for x in p.steps] == [("press", "Nuevo"), ("type", "Nombre"), ("type", "Plan"), ("press", "Avisos"), ("press", "Guardar")]
    assert p.steps[3]["was"] == "off" and p.proof == {"at": 4, "values": [0, 1], "lines": []}
    assert "Ana" not in p.payload()
    with pytest.raises(ProcessError, match="button"):
        Shown().finish("x", "")


def test_enter_sends_what_the_user_filled_in():
    new, plan = {"role": "AXButton", "title": "Nuevo"}, {"role": "combobox", "title": "Plan", "value": "Básico"}
    form = lambda n, p: {1: {**NAME, "value": n}, 2: {**plan, "value": p}, 4: SAVE}

    def begun(n="Ana"):
        s = Shown()
        s.entered({1: new})  # before the row began
        s.pressed(new, {1: new})
        s.look(form("", "Básico"))
        s.look(form(n, "Básico"))
        s.text = "lista"
        return s

    s = begun()
    s.entered({1: new})  # the page had already changed
    s.entered({1: new})  # held down
    p, values = s.finish("Alta", "lista\nAna")
    assert values == ["Ana"] and p.proof == {"at": 3, "values": [0], "lines": []}
    assert [x.get("line") or (x["do"], x["label"]) for x in p.steps] == [("press", "Nuevo"), ("type", "Nombre"), ("focus", "Nombre"), "press enter"]
    s = begun()  # a new line in the text, then the button
    s.entered(form("Ana", "Básico"))
    s.look(form("Ana\nRuiz", "Básico"))
    s.pressed(SAVE, form("Ana\nRuiz", "Básico"))
    p, values = s.finish("Alta", "lista\nAna")
    assert values == ["Ana\nRuiz"] and [x["do"] for x in p.steps] == ["press", "type", "press"]
    s = begun()  # Enter closed a drop-down
    s.look(form("Ana", "Oro"))
    s.entered(form("Ana", "Oro"))
    s.pressed(SAVE, form("Ana", "Oro"))
    assert [x["do"] for x in s.finish("Alta", "lista\nAna")[0].steps] == ["press", "type", "type", "press"]
    with pytest.raises(ProcessError, match="not sent"):
        begun().finish("Alta", "lista")
    s = begun()
    s.pressed(SAVE, form("Ana", "Básico"))
    s.entered({1: new})
    with pytest.raises(ProcessError, match="mouse"):
        s.finish("Alta", "lista\nAna")


def test_a_field_first_seen_full_is_told():
    new = {"role": "AXButton", "title": "Nuevo"}
    other = {"role": "field", "title": "Correo", "value": ""}
    s = Shown()
    s.pressed(new, {1: new})
    s.look({1: {**NAME, "value": "Ana"}, 2: other, 4: SAVE})
    s.look({1: {**NAME, "value": "Ana"}, 2: {**other, "value": "a@x.com"}, 4: SAVE})
    assert [k[1] for k in s.had] == ["Nombre"]
    s.look({1: {**NAME, "value": "Ana Ruiz"}, 2: {**other, "value": "a@x.com"}, 4: SAVE})
    assert not s.had  # it was still being typed


def test_an_option_goes_by_the_name_of_its_list():
    plan, gold = {"role": "combobox", "title": "Plan"}, {"role": "row", "title": "Oro"}
    t = Teaching("Alta", ["Ana", "Oro"], "")
    for verb, el, text in (("el_type", NAME, "Ana"), ("el_press", plan, None), ("el_press", gold, None), ("el_press", SAVE, None)):
        t.saw(Command(verb, {"element": el, **({"text": text} if text else {})}, "", 0), el, {1: el})
    assert t.finish("Ana | Oro").fields == ["Nombre", "Plan"]
