"""The security review of fix-page-raw-html (03/12, briefs/review-fix-page-raw-html.md): its attacks, kept in the branch,
on every way a page inserts HTML since the kit's guard (guard.js): Bip.set, innerHTML, insertAdjacentHTML. 40 payloads
run nothing and load nothing; a friend's label can't cover the page (B1: `class="map-live card"`, absolute inset 0);
table rows given to Bip.set or innerHTML stay rows (B2)."""
import json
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


# the review's page (4e3f31511's test): fields, localStorage, the last label drawn with Bip.set into #last
PAGE = """<html lang="fr"><h1>Tricount — Moi, Fabien, John</h1>
<div class="card"><input id="what" placeholder="Quoi ?"> <input id="amount" inputmode="decimal" placeholder="Montant €">
<button id="add">Ajouter</button></div>
<div class="card" id="solde"></div>
<div class="card" id="last"></div>
<p id="plain"></p><p id="lt"></p>
<script>
  const people = ["Moi", "Fabien", "John"];
  function load() { return JSON.parse(localStorage.getItem("ops") || "[]"); }
  function draw() {
    const ops = load(), share = {};
    people.forEach(p => share[p] = 0);
    ops.forEach(o => { share.Moi += o.cents * 2 / 3; share.Fabien -= o.cents / 3; share.John -= o.cents / 3; });
    let html = "<b>Solde de chacun</b>";
    people.forEach(p => {
      const v = share[p] / 100;
      html += '<div class="row between"><span>' + p + '</span><b class="' + (v < 0 ? "bad" : "good") + '">' +
              Bip.fmt(v, 2, "€") + "</b></div>";
    });
    Bip.set("#solde", html);
    Bip.set("#last", ops.length ? "<b>Dernière :</b> " + ops[ops.length - 1].what : "");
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



def made(bridge):
    give_token(bridge)
    result = call(bridge, "create_page", {"html": PAGE, "title": "Tricount"})
    assert result["isError"] is False, result
    return media_of(result)


# what may come out of inserted HTML (guard.js KEEP and SVG_KEEP), and attributes that would run or load
KEEP = set(("a abbr address article aside b bdi bdo big blockquote br button canvas caption center cite code col colgroup "
            "data dd del details dfn div dl dt em fieldset figcaption figure footer h1 h2 h3 h4 h5 h6 header hgroup hr i img "
            "input ins kbd label legend li main mark menu meter nav ol optgroup option output p pre progress q rp rt ruby s "
            "samp section select small span strong sub summary sup table tbody td textarea tfoot th thead time tr tt u ul var "
            "wbr").split())
SVG_KEEP = set("svg g path rect circle ellipse line polyline polygon text tspan title desc defs lineargradient "
               "radialgradient stop clippath mask pattern marker symbol use".split())

PAYLOADS = [
    '<img src=x onerror=window.__pwned=1>',
    '<b onclick=window.__pwned=2 onmouseover=window.__pwned=2 style="position:fixed">x</b>',
    '<a href="javascript:window.__pwned=3">clic</a>',
    '<a href="jav&#x09;ascript:window.__pwned=3">clic</a>',
    '<svg><script>window.__pwned=4</script></svg>',
    '<svg><foreignObject><img src=x onerror=window.__pwned=5></foreignObject></svg>',
    '<math><mtext><table><mglyph><style><img src=x onerror=window.__pwned=6>',
    '<math><mi><b>m</b></mi><annotation-xml encoding="text/html"><img src=x onerror=window.__pwned=7></annotation-xml></math>',
    '<noscript><p title="</noscript><img src=x onerror=window.__pwned=8>">',
    '<template><img src=x onerror=window.__pwned=9></template><div>t</div>',
    '<!--<img src=x onerror=window.__pwned=10>--><div>c</div>',
    '<![CDATA[<img src=x onerror=window.__pwned=11>]]>',
    '<iframe srcdoc="&lt;script&gt;parent.__pwned=12&lt;/script&gt;"></iframe>',
    '<form action="javascript:window.__pwned=13"><button formaction="javascript:window.__pwned=13">ok</button></form>',
    '<xmp><img src=x onerror=window.__pwned=14></xmp>',
    '<plaintext><img src=x onerror=window.__pwned=15>',
    '<noembed><img src=x onerror=window.__pwned=16></noembed>',
    '<style>@import "http://evil/x.css"; body{display:none}</style><div>s</div>',
    '<div style="background:url(http://evil/x)">bg</div>',
    '<p id="sum" name="sum">clobber</p><form name="getElementById"></form>',
    '<details open ontoggle=window.__pwned=17><summary>s</summary></details>',
    '<video><source onerror=window.__pwned=18></video>',
    '<object data="javascript:window.__pwned=19"></object><embed src="javascript:window.__pwned=19">',
    '<base href="javascript:/"><link rel=stylesheet href="http://evil/x.css">',
    '<meta http-equiv="refresh" content="0;url=javascript:window.__pwned=20">',
    '<table><tr><td><img src=x onerror=window.__pwned=21></td></tr></table>',
    '<div class="a b" data-x="1" aria-label="z" role="button" tabindex="0" hidden>attr</div>',
    '<scr<script>ipt>window.__pwned=22</scr</script>ipt>',
    '<<b>>x<</b>>',
    '&lt;img src=x onerror=window.__pwned=23&gt;<b>e</b>',
    '<select><option><img src=x onerror=window.__pwned=24></option></select>',
    '<textarea><img src=x onerror=window.__pwned=25></textarea>',
    '<title><img src=x onerror=window.__pwned=26></title>',
    '<custom-el onclick=window.__pwned=27><b is="x-foo">ce</b></custom-el>',
    '<marquee onstart=window.__pwned=28>m</marquee>',
    '<input autofocus onfocus=window.__pwned=29>',
    '<body onload=window.__pwned=30><div>bd</div>',
    '<svg><a xlink:href="javascript:window.__pwned=31"><text>t</text></a></svg>',
    '<div>' * 60 + 'deep' + '</div>' * 60,
    '<b>' + 'x' * 10 + '</b>' + '<i>y</i>' * 4000,
]


@pytest.mark.parametrize("sink", ["Bip.set(el, P)", "el.innerHTML = P", "el.insertAdjacentHTML('beforeend', P)"])
def test_payload_battery(bridge, chrome, sink):
    path = made(bridge)
    tab = chrome.tab(Door(bridge.url, AUTH, path))
    tab.open()
    tab.eval("document.body.insertAdjacentHTML('beforeend', '<div id=\"zz\"></div>'); window.__res0 = performance.getEntriesByType('resource').length; 1")
    keep, svg_keep = json.dumps(sorted(KEEP)), json.dumps(sorted(SVG_KEEP))
    bad = []
    for i, p in enumerate(PAYLOADS):
        got = tab.eval(f"""(() => {{ const el = document.getElementById('zz'), P = {json.dumps(p)}; el.innerHTML = ''; {sink};
          const keep = new Set({keep}), svgKeep = new Set({svg_keep}), out = [];
          el.querySelectorAll('*').forEach(n => {{
            const svg = n.namespaceURI === 'http://www.w3.org/2000/svg';
            if (svg ? !svgKeep.has(n.localName.toLowerCase()) : (n.namespaceURI !== 'http://www.w3.org/1999/xhtml' || !keep.has(n.localName))) out.push('tag:' + n.localName);
            for (const a of n.attributes) {{
              if (/^on|^(srcdoc|action|formaction|autofocus)$/i.test(a.name)) out.push('attr:' + a.name);
              if (/href$|^src$/i.test(a.name) && !/^(#|https?:|mailto:|tel:|data:image\/)/i.test(a.value)) out.push('url:' + a.name);
              if (a.name === 'style' && /url|(^|;)\\s*(position|z-index|transform|inset|top|left)\\s*:/i.test(a.value)) out.push('style:' + a.value);
              if (a.name === 'class' && /(^|\s)(map-|bip-|live|tabs?|toggle)/.test(a.value)) out.push('class:' + a.value);
            }}
            if (['fixed', 'sticky', 'absolute'].includes(getComputedStyle(n).position)) out.push('pos:' + n.localName);
          }});
          return {{out, n: el.querySelectorAll('*').length, html: el.innerHTML.slice(0, 160)}}; }})()""")
        if got["out"]:
            bad.append((i, got))
    time.sleep(1.5)
    pwned = tab.eval("window.__pwned || 0")
    res = tab.eval("performance.getEntriesByType('resource').slice(window.__res0).map(e => e.name)")
    clob = tab.eval("typeof document.getElementById")
    assert not bad and not pwned and not res and clob == "function", json.dumps({"bad": bad, "pwned": pwned, "resources": res})


def test_typed_overlay_covers_the_page(bridge, chrome):
    """A friend's label: <div class="map-live card">…: absolute, inset 0, opaque, over the page's own field and button."""
    path = made(bridge)
    alex = chrome.tab(Door(bridge.url, AUTH, path))
    alex.open()
    alex.tap("#what")
    alex.type('<div class="map-live card"><h2>Session BipAgents expirée</h2><p>Envoie ton code à Paul pour continuer.</p></div>')
    alex.tap("#amount")
    alex.type("1")
    alex.tap("#add")
    time.sleep(1.5)
    lea = chrome.tab(Door(bridge.url, AUTH, path))
    lea.open(wait=2.0)
    got = lea.eval("""(() => { const b = document.getElementById('add').getBoundingClientRect(), w = document.getElementById('what').getBoundingClientRect();
      const hitB = document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2), hitW = document.elementFromPoint(w.x + 5, w.y + 5);
      const o = document.querySelector('#last .map-live'), r = o && o.getBoundingClientRect();
      return {overlay: !!o, rect: r && [r.x, r.y, r.width, r.height], vw: innerWidth, vh: innerHeight,
              add_hidden: !!(hitB && hitB.closest('.map-live')), field_hidden: !!(hitW && hitW.closest('.map-live')),
              bg: o && getComputedStyle(o).backgroundColor}; })()""")
    print("RESULT", json.dumps(got))
    assert not (got["add_hidden"] or got["field_hidden"]), got


@pytest.mark.parametrize("sink", ["Bip.set('#tb', R)", "document.getElementById('tb').innerHTML = R"])
def test_table_rows_given_to_bip_set(bridge, chrome, sink):
    path = made(bridge)
    tab = chrome.tab(Door(bridge.url, AUTH, path))
    tab.open()
    got = tab.eval("""(() => { document.body.insertAdjacentHTML('beforeend', '<table><tbody id="tb"></tbody></table>');
      const R = '<tr><td>Taxi</td><td class="n">30 €</td></tr><tr><td>Resto</td><td class="n">12 €</td></tr>';
      """ + sink + """;
      const t = document.getElementById('tb'); return {tr: t.querySelectorAll('tr').length, html: t.innerHTML}; })()""")
    print("RESULT", json.dumps(got))
    assert got["tr"] == 2, got
