"""`freefall clone`: the parts around the model, with a scripted model."""

import asyncio
from io import BytesIO

import pytest
from PIL import Image

from freefall import clone

PAGE = "<!doctype html><html><head><title>x</title></head><body>{}</body></html>"


def picture():
    buf = BytesIO()
    Image.new("RGB", (400, 600), "white").save(buf, "PNG")
    return buf.getvalue()


class Model:
    def __init__(self, *replies):
        self.replies, self.calls = list(replies), []

    async def stream(self, messages, images=(), max_tokens=0):
        self.calls.append((messages, len(images)))
        yield self.replies.pop(0)


def build(model, tmp_path, monkeypatch, checks):
    checks = iter(checks)
    current = {}

    def shot(browser, page, size):
        current["c"] = next(checks)
        return picture(), current["c"].errors

    monkeypatch.setattr(clone, "picture_of", shot)
    monkeypatch.setattr(clone, "self_test", lambda *a: current["c"].tests)
    return asyncio.run(
        clone.build(model, [picture()], tmp_path / "out", name="Calc", rounds=2, browser="edge", notes="button 7")
    )


def test_it_corrects_itself_and_keeps_the_better_version(tmp_path, monkeypatch):
    model = Model(PAGE.format("one"), PAGE.format("two"), "OK")
    bad, good = clone.Check(tests=[("adds", False)]), clone.Check(tests=[("adds", True)])
    result = build(model, tmp_path, monkeypatch, [bad, good])
    page = (tmp_path / "out" / "index.html").read_text(encoding="utf-8")
    assert "two" in page and result.failures == 0 and "Content-Security-Policy" in page
    assert [n for _, n in model.calls] == [1, 2, 2], "the corrections see the original and the copy"
    assert "FAILED" in model.calls[1][0][-1].content


def test_a_worse_version_never_replaces_a_better_one(tmp_path, monkeypatch):
    model = Model(PAGE.format("one"), PAGE.format("two"), "OK")
    build(model, tmp_path, monkeypatch, [clone.Check(tests=[("a", True)]), clone.Check(tests=[("a", False)])])
    assert "one" in (tmp_path / "out" / "index.html").read_text(encoding="utf-8")


def test_a_reply_cut_at_the_limit_goes_on(tmp_path):
    whole = PAGE.format("long")
    model = Model(whole[:40], whole[40:])
    assert clone.document(asyncio.run(clone.ask(model, [clone.Message("system", "s"), clone.Message("user", "u")], [])))


def test_prose_instead_of_a_page_is_an_error(tmp_path, monkeypatch):
    with pytest.raises(clone.CloneError, match="did not write a page"):
        build(Model("I cannot do that"), tmp_path, monkeypatch, [])


def test_the_copy_is_offline_whatever_the_model_wrote():
    page = clone.lock('<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src *">')
    assert page.count("Content-Security-Policy") == 1 and "connect-src 'none'" in page
    assert "form-action 'none'" in clone.lock("<!doctype html><p>hi</p></html>")


@pytest.mark.parametrize("bad", ["file:///C:/x", "javascript:alert(1)", "https://u@x.com", "http://", 'x.com/"a'])
def test_only_web_addresses(bad):
    with pytest.raises(clone.CloneError):
        clone.web_url(bad)


@pytest.mark.skipif(clone.find_browser() is None, reason="needs Edge or Chrome")
def test_a_real_browser_runs_the_self_test_and_blocks_the_network():
    page = clone.lock(
        PAGE.format(
            "<script>window.__selftest = async () => { let blocked = false;"
            "try { await fetch('https://example.com'); } catch { blocked = true; }"
            "return [{name: 'offline', ok: blocked}, {name: 'no', ok: false}]; }</script>"
        )
    )
    assert clone.self_test(clone.find_browser(), page, (400, 400)) == [("offline", True), ("no", False)]


@pytest.mark.skipif(clone.find_browser() is None, reason="needs Edge or Chrome")
def test_a_narrow_app_is_pictured_whole():
    page = PAGE.format('<style>body{margin:0;background:#00f}</style><b style="position:fixed;right:0;top:0;'
                       'width:20px;height:20px;background:#f00"></b>')
    data, _ = clone.picture_of(clone.find_browser(), page, (400, 640))
    img = Image.open(BytesIO(data)).convert("RGB")
    assert img.size == (400, 640) and img.getpixel((395, 5)) == (255, 0, 0) and img.getpixel((5, 635)) == (0, 0, 255)
