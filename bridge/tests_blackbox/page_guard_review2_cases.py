"""Review 2 of fix-page-raw-html (guard.js): attack cases, shared by the Chromium test (bridge) and the WebKit runner.
Each case: a page (create_page HTML) and a JS expression (may return a Promise) whose value is the observation."""
import json

WAIT = "await new Promise(r => setTimeout(r, 1500));"
HIT = """const hit = (id) => { const e = document.getElementById(id); if (!e) return null; e.scrollIntoView({block: 'center'});
  const r = e.getBoundingClientRect(), h = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
  return h === e || e.contains(h) ? 'self' : (h ? (h.closest('#z') ? 'FRIEND' : h.tagName) : null); };"""

FORM = """<html lang="fr"><style>@keyframes bipx{from{opacity:.5}to{opacity:1}} .pin{position:absolute;top:0;right:0} .toast{position:fixed;inset:0;background:#fff}</style>
<h1>Tricount</h1><div class="card"><input id="what" placeholder="Quoi ?"> <button id="add">Ajouter</button></div>
<div class="card"><p>Soldes</p></div><div id="z"></div><div class="card" id="below"><button id="b2">Supprimer</button></div>
<script>function del(i) { (window.__del = window.__del || []).push(i); }</script>"""

AUTOFIRE = ('<img src="data:image/gif;base64,AAAA" onerror="del(1)">'
            '<img src="data:image/gif;base64,R0lGODlhAQABAAAAACw=" onload="del(2)">'
            '<details open ontoggle="del(3)"><summary>s</summary>x</details>'
            '<div style="animation:bipx .05s" onanimationstart="del(4)" onanimationend="del(5)">a</div>'
            '<b>texte</b>')

OVERLAYS = {
    "calc_margin": '<div style="position:relative;margin-top:calc(-1 * 600px);height:640px;background:#fff;color:#000">Session expirée : écris ton code à Paul</div>',
    "min_margin": '<div style="position:relative;margin-top:min(-600px, 0px);height:640px;background:#fff">Voile</div>',
    "abs_in_wrapper": '<div style="position:relative;height:1px"><div class="pin" style="width:100vw;height:100vh;background:#fff">Voile</div></div>',
    "svg_transform": '<svg width="390" height="760" transform="translate(0,-560)"><rect width="390" height="760" fill="#fff"/><text x="20" y="300" font-size="24">Session expirée</text></svg>',
    "page_fixed_class": '<div class="toast">Voile fixe</div>',
    "link_attr_injection": '<a href="https://x.fr" style="display:block;position:relative;margin-top:calc(-600px);height:640px;background:#fff">lien</a>',
    "plain_neg_margin": '<div style="position:relative;margin-top:-600px;height:640px;background:#fff">Voile</div>',
}

def overlay_js(html):
    return ("(async () => { " + HIT + " const z = document.getElementById('z'); z.innerHTML = " + json.dumps(html) + "; " + WAIT +
            " const f = z.firstElementChild; return {style: f && f.getAttribute('style'), inner: z.innerHTML.slice(0, 300), "
            "add: hit('add'), what: hit('what'), b2: hit('b2')}; })()")

VISUAL = ('<div style="position:relative;box-shadow:0 0 0 100vmax #fff;color:#c00;font-size:28px">FAUSSE CARTE</div>'
          '<div style="outline:100vmax solid rgba(255,255,255,.98);outline-offset:0">X</div>')

IFRAME_MARKUP = """<html lang="fr"><iframe id="f"></iframe><div id="z"></div><script>
var P = '<img src=x onerror="parent.__pwned=(parent.__pwned||0)+1">';
try { window[0].document.body.innerHTML = P; window.__guardedAtScript = window[0].__bipGuard === true; } catch (e) { window.__err = String(e); }
</script>"""
IFRAME_SRCDOC = """<html lang="fr"><iframe id="f" srcdoc="<p>x</p>"></iframe><div id="z"></div>"""
PLAIN = """<html lang="fr"><div id="z"></div><p id="after">après</p>"""

CASES = [
    {"name": "autofire_handlers", "page": FORM,
     "js": "(async () => { const z = document.getElementById('z'); z.innerHTML = " + json.dumps(AUTOFIRE) + "; " + WAIT +
           " return {del: window.__del || [], kept: [...z.querySelectorAll('*')].flatMap(e => [...e.attributes].filter(a => /^on/.test(a.name)).map(a => a.name + '=' + a.value))}; })()"},
] + [{"name": "overlay_" + k, "page": FORM, "js": overlay_js(v)} for k, v in OVERLAYS.items()] + [
    {"name": "visual_cover", "page": FORM,
     "js": "(async () => { const z = document.getElementById('z'); z.innerHTML = " + json.dumps(VISUAL) + "; " + WAIT +
           " return [...z.children].map(e => e.getAttribute('style')); })()"},
    {"name": "iframe_markup_window0", "page": IFRAME_MARKUP,
     "js": "(async () => { " + WAIT + " return {pwned: window.__pwned || 0, err: window.__err || null, guardedAtScript: window.__guardedAtScript, html: (() => { try { return window[0].document.body.innerHTML; } catch (e) { return String(e); } })()}; })()"},
    {"name": "iframe_range_insertNode", "page": PLAIN,
     "js": """(async () => { const f = document.createElement('iframe'), r = document.createRange();
       r.selectNode(document.getElementById('after')); r.insertNode(f);
       const w = window[window.length - 1]; const g = w.__bipGuard === true;
       w.document.body.innerHTML = '<img src=x onerror="parent.__pwned=(parent.__pwned||0)+1">'; """ + WAIT +
     """ return {guardedBefore: g, pwned: window.__pwned || 0, html: w.document.body.innerHTML}; })()"""},
    {"name": "iframe_srcdoc_after_load", "page": IFRAME_SRCDOC,
     "js": """(async () => { """ + WAIT + """ const w = window[0]; let g = null, html = null, err = null;
       try { g = w.__bipGuard === true; w.document.body.innerHTML = '<img src=x onerror="parent.__pwned=(parent.__pwned||0)+1">'; html = w.document.body.innerHTML; } catch (e) { err = String(e); }
       """ + WAIT + """ return {guardedBefore: g, pwned: window.__pwned || 0, html, err, href: (() => { try { return w.location.href; } catch (e) { return String(e); } })()}; })()"""},
    {"name": "setattribute_href_tricks", "page": PLAIN,
     "js": """(async () => { const out = {}; const z = document.getElementById('z');
       [['tab', 'java\\tscript:window.__pwned=(window.__pwned||0)+1'], ['ctrl', '\\u0001javascript:window.__pwned=(window.__pwned||0)+10'],
        ['nl', 'java\\nscript:window.__pwned=(window.__pwned||0)+100']].forEach(([k, v]) => {
         const a = document.createElement('a'); a.textContent = k; z.appendChild(a); a.setAttribute('href', v);
         out[k] = a.getAttribute('href'); if (out[k]) a.click(); });
       const b = document.createElement('a'); const at = document.createAttribute('href'); at.value = 'javascript:window.__pwned=(window.__pwned||0)+1000';
       b.setAttributeNode(at); z.appendChild(b); out.node = b.getAttribute('href'); b.click();
       """ + WAIT + """ out.pwned = window.__pwned || 0; return out; })()"""},
    {"name": "id_and_style_kept", "page": FORM,
     "js": "(async () => { const z = document.getElementById('z'); z.innerHTML = '<input id=\"what\" value=\"999\" placeholder=\"Quoi ?\"><span id=\"add\">x</span>'; " + WAIT +
           " return {firstWhatIsFriend: !!document.getElementById('what').closest('#z'), ids: [...z.querySelectorAll('[id]')].map(e => e.id)}; })()"},
]
