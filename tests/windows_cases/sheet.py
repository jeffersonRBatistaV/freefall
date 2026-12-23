# run by LibreOffice's own python: uno_do.py reset TASK | read | quit
import json, sys, uno
c = uno.getComponentContext(); r = c.ServiceManager.createInstanceWithContext("com.sun.star.bridge.UnoUrlResolver", c)
x = r.resolve("uno:socket,host=127.0.0.1,port=8792;urp;StarOffice.ComponentContext")
desk = x.ServiceManager.createInstanceWithContext("com.sun.star.frame.Desktop", x)
if sys.argv[1] == "quit":
    d = desk.getCurrentComponent()
    if d: d.setModified(False)
    desk.terminate(); sys.exit()
dr = next((e for e in desk.Components if hasattr(e, "DrawPages") and not hasattr(e, "Sheets")), None)
if dr is not None:
    out = []
    if sys.argv[1] != "reset":
        g = dr.DrawPages.getByIndex(0)
        for i in range(g.Count):
            h = g.getByIndex(i); out.append(dict(type=h.ShapeType, x=h.Position.X, y=h.Position.Y, w=h.Size.Width, h=h.Size.Height, text=getattr(h, "String", ""), fill=hex(h.FillColor) if hasattr(h, "FillColor") else None))
        print(json.dumps(out))
    sys.exit()
d = next(e for e in desk.Components if hasattr(e, "Sheets")); s = d.Sheets.getByIndex(0)
if sys.argv[1] == "reset":
    s.clearContents(1023)
    if sys.argv[2] != "x_tabla":
        for r, row in enumerate([("Mes", "Ventas", "Gastos"), ("Enero", 1200, 800), ("Febrero", 950, 700), ("Marzo", 1810, 990), ("Abril", 1330, 1210), ("Mayo", 1475, 640)]):
            for c, v in enumerate(row):
                k = s.getCellByPosition(c, r)
                if isinstance(v, str): k.String = v
                else: k.Value = v
    d.CurrentController.select(s.getCellByPosition(0, 0)); d.CurrentController.select(d.createInstance("com.sun.star.sheet.SheetCellRanges"))
else:
    out = {}
    for r in range(12):
        for c in range(6):
            k = s.getCellByPosition(c, r)
            if k.Type.value != "EMPTY": out[f"{chr(65 + c)}{r + 1}"] = [k.String if k.Type.value == "TEXT" else k.Value, k.Formula]
    print(json.dumps(out))
