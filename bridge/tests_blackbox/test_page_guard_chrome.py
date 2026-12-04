"""The page guard (bridge-rs/assets/static/pagekit/guard.js), in a real Chromium through the app's door.

Alex 03/12: on 1.2 a Tricount's « Solde de chacun » and « Transferts à faire » cards showed `<b>Solde de chacun</b><div
class="row between">…` as raw text: a page with fields or localStorage was refused for innerHTML, so the model put its
HTML through Bip.set (text). Pages are free (« THE LOOK IS YOURS »): innerHTML is allowed again, and every piece of HTML
a page inserts while it runs is cleaned by the kit instead. Here: the Tricount drawn with innerHTML shows elements; what
one person types, inserted by any sink in another person's page, runs nothing, loads nothing, can't overlay; the page's
own markup is untouched; the page can't take the guard off, nor reach the browser's own setters through a frame."""
import re
import time

import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, give_token, media_of
from bbkit.page_app import CHROME, Chrome, Door

pytestmark = pytest.mark.skipif(CHROME is None, reason="no Chromium on this machine")


@pytest.fixture
def chrome():
    browser = Chrome()
    yield browser
    browser.close()


def made(bridge, html, title):
    give_token(bridge)
    result = call(bridge, "create_page", {"html": html, "title": title})
    assert result["isError"] is False, result
    return media_of(result)


# Alex's page as models write it: fields, localStorage, balances and lines built as HTML strings with innerHTML, the
# expense's label (typed by anyone) in them as it is, a delete button with an inline handler on each line.
TRICOUNT = """<html lang="fr"><h1>Tricount — Moi, Fabien, John</h1>
<div class="card"><input id="what" placeholder="Quoi ?"> <input id="amount" inputmode="decimal" placeholder="Montant €">
<button id="add">Ajouter</button></div>
<div class="card" id="solde"></div>
<ul id="lines"></ul>
<p id="plain"></p><p id="lt"></p>
<script>
  const people = ["Moi", "Fabien", "John"];
  function load() { return JSON.parse(localStorage.getItem("ops") || "[]"); }
  function del(i) { const ops = load(); ops.splice(i, 1); localStorage.setItem("ops", JSON.stringify(ops)); draw(); }
  function draw() {
    const ops = load(), share = {};
    people.forEach(p => share[p] = 0);
    ops.forEach(o => { share.Moi += o.cents * 2 / 3; share.Fabien -= o.cents / 3; share.John -= o.cents / 3; });
    let html = "<b>Solde de chacun</b>";
    people.forEach(p => {
      const v = share[p] / 100;
      html += '<div class="row between"><span>' + p + '</span><b class="' + (v < 0 ? "bad" : "good") +
              '" style="color:' + (v < 0 ? "#c33" : "#2a2") + '">' + Bip.fmt(v, 2, "€") + "</b></div>";
    });
    document.getElementById("solde").innerHTML = html;
    document.getElementById("lines").innerHTML = ops.map((o, i) =>
      `<li class="line">${o.what} <button class="x" onclick="del(${i})">✕</button></li>`).join("");
    Bip.set("#plain", 42);
    Bip.set("#lt", "3 < 5 et x<y");
  }
  document.getElementById("add").addEventListener("click", () => {
    const ops = load();
    ops.push({ what: document.getElementById("what").value, cents: Math.round(parseFloat(document.getElementById("amount").value) * 100) });
    localStorage.setItem("ops", JSON.stringify(ops));
    draw();
  });
  addEventListener("storage", draw);
  draw();
</script>"""

PAYLOAD = ('<img src=x onerror="window.__pwned=1"><b class="x" onclick="window.__pwned=2" style="color:red">Resto</b>'
           '<a href="javascript:window.__pwned=3">lien</a><script>window.__pwned=4</script>'
           '<svg><animate onbegin="window.__pwned=5" attributeName="x" dur="1s"/><a href="javascript:window.__pwned=9">'
           '<text>t</text></a></svg><iframe srcdoc="<script>parent.__pwned=6</script>"></iframe>'
           '<div style="position:fixed;inset:0;z-index:99999;background:url(https://evil.test/x)">voile</div>'
           '<u class="bad&quot;onmouseover">u</u><button onclick="alert(1)">a</button><i onclick="fetch(\'x\')">f</i>'
           '<details open ontoggle="window.__pwned=7">d</details><form action="https://evil.test"><input name=pw></form>'
           '<math><mi xlink:href="javascript:window.__pwned=8">m</mi></math>')

BAD = "img[src]:not([src^='data:']),a[href^='javascript'],script,iframe,animate,form,math,[ontoggle],[onerror],[onbegin]"


def add(tab, what, amount):
    tab.tap("#what")
    tab.type(what)
    tab.tap("#amount")
    tab.type(amount)
    tab.tap("#add")
    time.sleep(0.5)


def test_tricount_with_innerhtml_shows_elements_not_raw_tags(bridge, chrome):
    path = made(bridge, TRICOUNT, "Tricount")
    tab = chrome.tab(Door(bridge.url, AUTH, path))
    tab.open()
    add(tab, "Taxi", "30")
    shown = tab.eval("document.getElementById('solde').innerText")
    assert "<b>" not in shown and "class=" not in shown and "<div" not in shown, shown
    got = tab.eval("""(() => { const s = document.getElementById('solde');
      return {rows: s.querySelectorAll('div.row.between').length, bad: s.querySelectorAll('b.bad').length,
              good: s.querySelectorAll('b.good').length, colour: getComputedStyle(s.querySelector('b.good')).color,
              title: s.firstElementChild && s.firstElementChild.tagName}; })()""")
    assert got == {"rows": 3, "bad": 2, "good": 1, "colour": "rgb(34, 170, 34)", "title": "B"}, got
    # a number, and text with « < » but no whole tag: text as before
    assert tab.eval("document.getElementById('plain').textContent") == "42"
    assert tab.eval("document.getElementById('lt').textContent") == "3 < 5 et x<y"
    # the line's inline handler calls the page's own function: it stays, and works
    assert tab.eval("document.querySelector('#lines button.x').getAttribute('onclick')") == "del(0)"
    tab.tap("#lines button.x")
    time.sleep(0.4)
    assert tab.eval("document.querySelectorAll('#lines li').length") == 0


def test_what_one_person_types_runs_nothing_and_cant_overlay_in_another_persons_page(bridge, chrome):
    path = made(bridge, TRICOUNT, "Tricount")
    alex = chrome.tab(Door(bridge.url, AUTH, path))
    alex.open()
    add(alex, PAYLOAD, "12")
    time.sleep(1.0)
    lea = chrome.tab(Door(bridge.url, AUTH, path))
    lea.open(wait=2.0)
    for tab in (alex, lea):
        assert not tab.eval("window.__pwned || 0"), "typed text ran as a script"
        got = tab.eval(f"""(() => {{ const l = document.getElementById('lines');
          const all = [...l.querySelectorAll('*')];
          return {{bad: l.querySelectorAll({BAD!r}).length, text: l.textContent,
                   handlers: all.flatMap(e => [...e.attributes].filter(a => /^on/.test(a.name)).map(a => a.name + '=' + a.value)),
                   styles: all.map(e => e.getAttribute('style')).filter(Boolean),
                   fixed: all.filter(e => ['fixed', 'absolute', 'sticky'].includes(getComputedStyle(e).position)).length,
                   html: l.innerHTML}}; }})()""")
        assert got["bad"] == 0, got
        assert got["fixed"] == 0 and not any("url(" in s or re.search(r"(^|;)\s*position\s*:", s) or "z-index" in s or "initial" in s for s in got["styles"]), got
        # only the page's own delete button keeps a handler
        assert got["handlers"] == ["onclick=del(0)"], got
        assert "Resto" in got["text"] and "lien" in got["text"] and "voile" in got["text"], got
        assert '<b class="x" style="color:red">Resto</b>' in got["html"] and "<u>u</u>" in got["html"], got
        assert not tab.eval("document.querySelector('input[name=pw]')"), "a field typed in became part of the page"


# The page itself (its own code, as a model may write it) inserting a payload by every sink there is.
SINKS = """<html lang="fr"><h1 id="t" onclick="window.__own=1">Static</h1>
<img id="own" src="data:image/gif;base64,R0lGODlhAQABAAAAACw=" onerror="window.__ownImg=1">
<style>#t{color:rgb(1,2,3)}</style><div id="box"></div><table><tbody id="rows"></tbody></table>
<svg id="chart" width="100" height="50"></svg><div id="c" style="width:300px"></div><div id="ed" contenteditable></div>
<script>window.__ran = true; function mine(x) { window.__mine = x; }</script>"""

P = '<img src=x onerror="window.__pwned=1"><script>window.__pwned=2</script><b>ok</b>'


def test_every_sink_cleans_and_the_pages_own_markup_is_untouched(bridge, chrome):
    path = made(bridge, SINKS, "Sinks")
    tab = chrome.tab(Door(bridge.url, AUTH, path))
    tab.open()
    # the page's own markup: as written, its handlers and scripts as usual
    assert tab.eval("window.__ran") is True
    assert tab.eval("document.getElementById('t').getAttribute('onclick')") == "window.__own=1"
    assert tab.eval("document.getElementById('own').getAttribute('onerror')") == "window.__ownImg=1"
    assert tab.eval("getComputedStyle(document.getElementById('t')).color") == "rgb(1, 2, 3)"
    got = tab.eval(f"""(() => {{
      const P = {P!r}, box = document.getElementById('box'), out = {{}};
      box.innerHTML = P; out.inner = box.innerHTML;
      box.insertAdjacentHTML('beforeend', P); out.adjacent = box.innerHTML;
      const s = document.createElement('span'); box.appendChild(s); s.outerHTML = P; out.outer = box.innerHTML;
      box.innerHTML = '';
      const f = document.createRange().createContextualFragment(P); box.appendChild(f); out.range = box.innerHTML;
      box.innerHTML = '';
      const d = new DOMParser().parseFromString(P, 'text/html'); box.append(...d.body.childNodes); out.parsed = box.innerHTML;
      box.innerHTML = '';
      if (Document.parseHTMLUnsafe) {{ const u = Document.parseHTMLUnsafe(P); box.append(...u.body.childNodes); }}
      if (box.setHTMLUnsafe) box.setHTMLUnsafe(P + box.innerHTML);
      if (!box.innerHTML) box.innerHTML = P;
      out.unsafe = box.innerHTML; box.innerHTML = '';
      const ed = document.getElementById('ed'); ed.focus();
      document.execCommand('insertHTML', false, P + '<input id="sneaky">'); out.exec = ed.innerHTML;
      const fr = document.createElement('iframe'); fr.srcdoc = P; out.srcdoc = fr.getAttribute('srcdoc');
      const b = document.createElement('b'); b.setAttribute('onclick', 'window.__pwned=3'); out.attr = b.getAttribute('onclick');
      b.setAttribute('onclick', 'mine(4)'); out.attrOwn = b.getAttribute('onclick');
      const a = document.createElement('a'); a.setAttribute('href', 'javascript:window.__pwned=4'); out.href = a.getAttribute('href');
      document.getElementById('rows').innerHTML = '<tr><td>a</td><td class="n">1</td></tr><tr><td>b</td><td>2</td></tr>';
      out.cells = document.querySelectorAll('#rows td').length;
      Bip.rows('#rows', [1], () => ['<span class="pill">Moi</span>', '<img src=x onerror="window.__pwned=6">3 €']);
      out.rowCells = [...document.querySelectorAll('#rows td')].map(td => td.innerHTML);
      document.getElementById('chart').innerHTML = '<rect x="0" y="0" width="10" height="20" fill="var(--c1)"/><text x="2" y="9">A</text><script>window.__pwned=5</script>';
      out.svg = [...document.getElementById('chart').children].map(e => e.namespaceURI.endsWith('svg') && e.localName);
      Bip.bars('#c', {{labels: ['L', 'M'], values: [5, 8]}}); out.bars = document.querySelectorAll('#c rect').length;
      return out; }})()""")
    time.sleep(0.8)
    assert not tab.eval("window.__pwned || 0"), got
    for sink in ("inner", "adjacent", "outer", "range", "parsed", "unsafe"):
        assert "onerror" not in got[sink] and "<script" not in got[sink] and "<b>ok</b>" in got[sink], (sink, got[sink])
    assert "onerror" not in got["exec"] and "<script" not in got["exec"] and "sneaky" not in got["exec"], got["exec"]
    assert "<script" not in (got["srcdoc"] or ""), got
    assert got["attr"] is None and got["attrOwn"] == "mine(4)" and got["href"] is None, got
    assert got["rowCells"] == ['<span class="pill">Moi</span>', '<img>3 €'], got
    assert got["cells"] == 4 and got["svg"] == ["rect", "text"] and got["bars"] >= 2, got


def test_the_page_cant_take_the_guard_off_nor_go_round_it_through_a_frame(bridge, chrome):
    path = made(bridge, "<html lang=\"fr\"><div id=\"box\"></div>", "Guard")
    tab = chrome.tab(Door(bridge.url, AUTH, path))
    tab.open()
    got = tab.eval("""(() => {
      const P = '<img src=x onerror="window.__pwned=1">', box = document.getElementById('box'), out = {};
      const d = Object.getOwnPropertyDescriptor(Element.prototype, 'innerHTML');
      out.configurable = d.configurable;
      try { Object.defineProperty(Element.prototype, 'innerHTML', { set(v) {} }); out.redefined = true; } catch (e) { out.redefined = false; }
      out.deleted = delete Element.prototype.innerHTML;
      try { Element.prototype.insertAdjacentHTML = function () {}; } catch (e) {}
      out.adjacentKept = Element.prototype.insertAdjacentHTML.toString().indexOf('[native code]') < 0;
      // a frame's window has the browser's own setters: guarded before the page can reach it
      const f = document.createElement('iframe'); document.body.appendChild(f);
      const fw = window.frames[0];
      const fd = Object.getOwnPropertyDescriptor(fw.Element.prototype, 'innerHTML');
      fd.set.call(box, P); out.viaFrame = box.innerHTML;
      fw.Element.prototype.insertAdjacentHTML.call(box, 'beforeend', P); out.viaFrameAdj = box.innerHTML;
      fw.document.body.innerHTML = P; out.inFrame = fw.document.body.innerHTML;
      out.open = window.open('about:blank');
      return out; })()""")
    time.sleep(0.8)
    assert not tab.eval("window.__pwned || 0"), got
    assert got["configurable"] is False and got["redefined"] is False and got["deleted"] is False, got
    assert got["adjacentKept"] is True, got
    for k in ("viaFrame", "viaFrameAdj", "inFrame"):
        assert "onerror" not in got[k], (k, got)
    assert got["open"] is None, got
