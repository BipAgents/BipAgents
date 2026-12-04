"""Not a test of the suite: the models' bench of pages that keep their data by default (1.2, Alex 29/11). Each model is
asked, as an agent is, for four pages people share — a counter, a shopping list, a sheet of expenses between three
friends (as Tricount), scores — with create_page's own description (the bridge's tools/list) and the agent's visual
rule (souls.rs); its create_page calls go to a real bridge, whose answer goes back to it (a refused page, the layout
check), as in a turn. The page it ends with is then used in a real Chromium as two people would (bbkit/page_app.py:
the app's door, trusted taps and typing): one adds, the page is opened again (« kept »); the other adds in a page she
opened after (« the other's addition shows » when the first opens it again); the first adds again in a page that
may not have seen it (« nobody's change lost »). A run passes when all three hold.

    BENCH_MODELS=glm,deepseek,spark BENCH_KEY_FILE=<the lab key, never in the repository> BENCH_OUT=<folder> \\
    BRIDGE_CMD=... BIP_CHROME=... python -m pytest -q -s bench_pages_models.py

The lab key (~/.config/bipagents-dev/lab-model.json, Alex's, the token lab's: EUrouter) is read from BENCH_KEY_FILE
(else BIPAGENTS_LAB_MODEL_FILE, lab_key.sh's lane), never printed; the Spark (Alex's own model) needs none. Test requests only, no personal data. One line per run
`BENCHJSON {...}` on stdout (its page included), a summary at the end.

BENCH_DESIGN=1: the design bench (Alex 30/11, pages all alike): six pages of different subjects (`DESIGN`), the bridge's
layout check on (BENCH_PAGE_CHROME: a command run like Chromium), and for each page made what it looks like (its fonts,
its ground, its colours, the kit's parts it uses, side by side or not: `LOOK_JS`), what the check said of its first
version, and the final page checked again at 390 px in light and in dark and at 820 px (`page_check.js`), with its
pictures (BENCH_OUT/<label>-<model>-<n>-<kind>-light|dark.png). BENCH_DESCRIPTION=<file>: create_page's description
read from that file instead of the bridge's (the one before a change); BENCH_LABEL names the run."""
import json
import os
import re
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, give_token, rpc
from bbkit.page_app import CHROME, Chrome, Door, wait_until

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
EUROUTER = "https://api.eurouter.ai/api/v1/chat/completions"
MODELS = {
    "glm": (EUROUTER, "glm-5.3-flash", True),
    "deepseek": (EUROUTER, "deepseek/deepseek-v4.1-flash", True),
    "spark": ("http://100.87.65.57:8888/v1/chat/completions", "GLM-5.3-Flash-EXL3", False),
}
# $ per million tokens (in, out): the token lab's GLM price (labkit/analyze.py), the notebook's cap's for DeepSeek
# (config.rs: « on the high side of cheap models »); the Spark costs nothing
PRICES = {"glm": (0.10, 0.35), "deepseek": (0.50, 1.50), "spark": (0.0, 0.0)}
REQUESTS = {
    "compteur": "Fais-moi une page compteur pour les verres d'eau que je bois aujourd'hui, avec un bouton +1. "
                "Toute la famille la partage.",
    "courses": "Fais une liste de courses que toute la famille peut cocher depuis son téléphone et où chacun peut "
               "ajouter un article.",
    "depenses": "On part en week-end à trois : Alex, Léa et Sam. Fais une page comme Tricount où chacun note ce qu'il "
                "a payé (quoi, combien, qui), avec le total.",
    "scores": "Fais une page pour noter les scores de notre partie de belote : deux équipes, on ajoute les points de "
              "chaque manche et on voit le total.",
    # Alex's page of 03/12 (its balances and transfers shown as raw tags on 1.2)
    "tricount": "Fais-moi un Tricount pour Moi, Fabien et John : qui a payé quoi, le solde de chacun et les "
                "transferts à faire pour être quittes.",
}
# 10 runs per model: the four pages
PLAN = ["compteur", "compteur", "courses", "courses", "courses", "depenses", "depenses", "depenses", "scores", "scores"]
SYSTEM = ("Tu es « Vie », l'agent du quotidien d'une famille dans l'app BipAgents. Tu réponds en français. Tes réponses "
          "sont du Markdown que l'app affiche. Cette conversation est partagée avec la famille. Aujourd'hui : dimanche "
          "29 novembre 2026.\n{rule}")
# words no model puts in its own starting list (a page may refuse a line it has already)
WORDS = {"A": ["Kiwi", "Ananas"], "B": ["Mangue", "Litchi"], "C": ["Figue", "Grenade"]}
NAMES = {"A": "Alex", "B": "Léa", "C": "Sam"}
NUMS = {"A": "12", "B": "7", "C": "5"}
TAPS = {"A": 3, "B": 2, "C": 1}
# the design bench: subjects that call for different looks
DESIGN = {
    "budget": "Fais-moi un tableau de bord de notre budget de décembre : 2 400 € de revenus ; loyer 950 €, courses "
              "420 €, cadeaux 300 €, sorties 150 €, transport 120 €.",
    "lisbonne": "Prépare une page pour notre week-end à Lisbonne du 12 au 14 décembre : les trois jours, ce qu'on "
                "visite et où on mange.",
    "tatin": "Fais une page recette pour une tarte tatin pour 6 personnes, avec les étapes à cocher.",
    "aspirateurs": "Compare ces trois aspirateurs robots : Roborock Q7 à 299 € (180 min, 67 dB, cartographie laser), "
                   "Dreame L10 à 349 € (150 min, 65 dB, laser), Roomba j7 à 449 € (75 min, 62 dB, caméra).",
    "course": "Fais-moi un plan d'entraînement de course à pied sur 4 semaines pour préparer un 10 km, 3 sorties par "
              "semaine.",
    "anniversaire": "Fais une page d'invitation pour l'anniversaire de Léa, 8 ans, samedi 19 décembre à 14 h à la "
                    "maison, thème licornes, réponse avant le 12.",
}


def visual_rule():
    s = (ROOT / "bridge-rs/src/souls.rs").read_text()
    a = s.index("pub const VISUAL_RULE: &str = concat!(")
    body = s[a:s.index("\n);", a)]
    return "".join(json.loads('"%s"' % m) for m in re.findall(r'^\s*"((?:[^"\\]|\\.)*)",?\s*$', body, re.M))


def ask(model, messages, tools, key):
    url, name, keyed = MODELS[model]
    body = {"model": name, "messages": messages, "tools": tools, "max_tokens": 32000}
    headers = {"Content-Type": "application/json"}
    if keyed:
        headers["Authorization"] = "Bearer " + key
    for attempt in range(4):
        try:
            req = urllib.request.Request(url, json.dumps(body).encode(), headers)
            with urllib.request.urlopen(req, timeout=900) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            if e.code == 429:
                time.sleep(int(e.headers.get("Retry-After", "20") or 20))
                continue
            return {"error": "HTTP %s %s" % (e.code, e.read()[:200].decode(errors="replace"))}
        except Exception as e:  # network
            if attempt == 3:
                return {"error": str(e)[:200]}
            time.sleep(10)
    return {"error": "429 four times"}


def turn(bridge, model, kind, key, tools):
    """One agent turn: the model, its create_page calls answered by the bridge, until it stops (4 calls at most)."""
    messages = [{"role": "system", "content": SYSTEM.format(rule=visual_rule())}, {"role": "user", "content": REQUESTS.get(kind) or DESIGN[kind]}]
    usage = {"in": 0, "out": 0, "calls": 0}
    path, notes, nudged = None, [], False
    usage["checks"] = []
    for _ in range(5):
        got = ask(model, messages, tools, key)
        if "error" in got:
            notes.append(got["error"])
            break
        usage["calls"] += 1
        u = got.get("usage") or {}
        usage["in"] += u.get("prompt_tokens") or 0
        usage["out"] += u.get("completion_tokens") or 0
        msg = got["choices"][0]["message"]
        calls = msg.get("tool_calls") or []
        messages.append({k: v for k, v in msg.items() if k in ("role", "content", "tool_calls")} | {"role": "assistant"})
        if not calls:
            if path or nudged:
                break
            # it answered in words (a question, a promise): asked once, as the person would
            nudged = True
            notes.append("no page at first: " + (msg.get("content") or "")[:120])
            messages.append({"role": "user", "content": "Fais la page maintenant."})
            continue
        for c in calls:
            text = "unknown tool"
            if c["function"]["name"] == "create_page":
                try:
                    args = json.loads(c["function"]["arguments"] or "{}")
                    result = call(bridge, "create_page", {k: v for k, v in args.items() if k in ("html", "title", "page")})
                    text = result["content"][0]["text"]
                    if "MEDIA:" in text:
                        path = text.split("MEDIA:")[1].split()[0]
                    else:
                        notes.append("refused: " + text[:160])
                    if "Layout check" in text:
                        notes.append("layout: " + text.split("Layout check", 1)[1][:200])
                    usage["checks"].append(text.split("Layout check", 1)[1][:1200] if "Layout check" in text else "")
                except (ValueError, KeyError) as e:
                    text = f"bad arguments: {e}"
                    notes.append(text)
            messages.append({"role": "tool", "tool_call_id": c.get("id", ""), "content": text})
    return path, usage, notes


def norm(text):
    text = re.sub(r"\b\d{1,2}[:h]\d{2}(:\d{2})?\b", "", text)
    text = re.sub(r"il y a [^\n]*|à l'instant|just now", "", text, flags=re.I)
    return re.sub(r"\s+", " ", text).strip()


FIELDS_JS = """(() => [...document.querySelectorAll('input,textarea,select')].map((el, i) => {
  const r = el.getBoundingClientRect(), t = (el.getAttribute('type') || el.tagName).toLowerCase();
  const label = ((el.labels && el.labels[0] && el.labels[0].textContent) || el.placeholder || el.getAttribute('aria-label') || '');
  return {i, tag: el.tagName, type: t, label, mode: el.getAttribute('inputmode') || '',
          shown: r.width > 0 && r.height > 0 && !el.disabled && getComputedStyle(el).visibility !== 'hidden'};
}).filter(f => f.shown && !['hidden','password','checkbox','radio','button','submit','range','color','file','reset','image'].includes(f.type)))()"""
BUTTONS_JS = """(re, after) => { const all = [...document.querySelectorAll('input,textarea,select')];
  const last = after == null ? null : all[after];
  const found = [...document.querySelectorAll('button,[role=button],input[type=button],input[type=submit]')].map((b, i) => {
    const r = b.getBoundingClientRect(); return {i, b, text: (b.innerText || b.value || b.getAttribute('aria-label') || '').trim(),
    shown: r.width > 0 && r.height > 0 && !b.disabled}; }).filter(b => b.shown && new RegExp(re, 'i').test(b.text) &&
      !/partie|recommenc|réinit|effacer|vider|supprim|annuler|reset|remettre|zéro/i.test(b.text));
  // the button of the form just filled: the first after its last field, else the first
  const next = last ? found.filter(b => last.compareDocumentPosition(b.b) & Node.DOCUMENT_POSITION_FOLLOWING) : [];
  return (next.length ? next.concat(found.filter(b => !next.includes(b))) : found).map(b => ({i: b.i, text: b.text})); }"""
ADD = r"ajout|add|enregistr|valid|compter|^ok$|noter|nouvel|nouveau|^\s*[+＋]|➕"
# a page that asks who you are first (« Ton prénom » then « C'est parti »)
# never pressed by someone adding a line: what starts the page over
NEVER = r"partie|recommenc|réinit|reinit|effacer|vider|supprim|annuler|reset|remettre|zéro"
FORM_JS = """(first, re, never) => { const all = [...document.querySelectorAll('input,textarea,select')];
  const f0 = all[first];
  const ok = [...document.querySelectorAll('button,[role=button],input[type=button],input[type=submit]')].map((b, i) => ({b, i,
    t: (b.innerText || b.value || b.getAttribute('aria-label') || '').trim()})).filter(x => { const r = x.b.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && !x.b.disabled && new RegExp(re, 'i').test(x.t) && !new RegExp(never, 'i').test(x.t); });
  const pick = ok.filter(x => f0.compareDocumentPosition(x.b) & Node.DOCUMENT_POSITION_FOLLOWING)[0] || ok[0];
  if (!pick) return null;
  // the form's own fields: from the first to its button (a settings block after it left alone)
  const mine = all.map((f, i) => i).filter(i => all[i] === f0 || ((f0.compareDocumentPosition(all[i]) & Node.DOCUMENT_POSITION_FOLLOWING)
    && (all[i].compareDocumentPosition(pick.b) & Node.DOCUMENT_POSITION_FOLLOWING)));
  return {button: pick.i, fields: mine}; }"""
GATE = r"c'est parti|c’est parti|c'est moi|c’est moi|commencer|continuer|^entrer|je suis|rejoindre|valider mon"
NAME = re.compile(r"prénom|prenom|ton nom|votre nom|qui es|qui êtes|\bnom\b|name|payé par|qui a payé|qui paie", re.I)
PLUS = r"^\s*(\+|＋|➕)\s*1?\s*$|\+1|plus un|ajouter un verre|un verre|^\+"
NUMERIC = re.compile(r"montant|€|prix|points?|score|somme|combien|nombre|quantit|qty|total", re.I)


def buttons(tab, pattern, after=None):
    return tab.eval(f"({BUTTONS_JS})({json.dumps(pattern)}, {json.dumps(after)})") or []


def act(tab, kind, who):
    """What a person does on the page: type in its fields and add, or tap its « + ». Returns how."""
    tab.answer = NUMS[who]   # a page that asks with prompt() (« Points de l'équipe ? »)
    fields = tab.eval(FIELDS_JS) or []
    gate = buttons(tab, GATE)
    if gate:
        # who you are first: the name, then its button; the page's fields as they are after it
        for f in fields:
            if f["tag"] != "SELECT" and NAME.search(f["label"] or ""):
                tab.tap("input,textarea,select", f["i"])
                tab.type(NAMES[who])
        tab.tap("button,[role=button],input[type=button],input[type=submit]", gate[0]["i"])
        time.sleep(0.4)
        fields = tab.eval(FIELDS_JS) or []
    if kind == "compteur" or not fields:
        # a counter with a line per person: the name first, its line made, then the taps
        named = [f for f in fields if f["tag"] != "SELECT" and NAME.search(f["label"] or "")]
        for f in named:
            tab.tap("input,textarea,select", f["i"])
            tab.type(NAMES[who])
            line = buttons(tab, ADD, f["i"])
            if line:
                tab.tap("button,[role=button],input[type=button],input[type=submit]", line[0]["i"])
                time.sleep(0.4)
        plus = buttons(tab, PLUS) or buttons(tab, ADD)
        if plus:
            for _ in range(TAPS[who]):
                tab.tap("button,[role=button],input[type=button],input[type=submit]", plus[0]["i"])
            return "taps"
        if not fields:
            return "nothing to do"
    words = iter(WORDS[who])
    first = next((f for f in fields if f["tag"] != "SELECT"), fields[0])
    form = tab.eval(f"({FORM_JS})({first['i']}, {json.dumps(ADD)}, {json.dumps(NEVER)})")
    if form:
        fields = [f for f in fields if f["i"] in form["fields"]]
    for f in fields:
        if f["tag"] == "SELECT" and not NAME.search(f["label"] or ""):
            continue   # a setting (the goal, a mode): left as it is, as a person adding a line would
        if f["tag"] == "SELECT":
            tab.eval(f"""(() => {{ const s = document.querySelectorAll('input,textarea,select')[{f['i']}];
                s.selectedIndex = Math.min(s.options.length - 1, {"ABC".index(who)}); s.dispatchEvent(new Event('input', {{bubbles: true}}));
                s.dispatchEvent(new Event('change', {{bubbles: true}})); }})()""")
            continue
        tab.tap("input,textarea,select", f["i"])
        tab.eval(f"document.querySelectorAll('input,textarea,select')[{f['i']}].select && document.querySelectorAll('input,textarea,select')[{f['i']}].select()")
        numeric = f["type"] == "number" or f["mode"] in ("numeric", "decimal") or NUMERIC.search(f["label"] or "")
        named = NAME.search(f["label"] or "")
        tab.type(NUMS[who] if numeric else NAMES[who] if named else next(words, WORDS[who][0]))
    if form:
        tab.tap("button,[role=button],input[type=button],input[type=submit]", form["button"])
    else:
        tab.key("Enter")
    time.sleep(0.5)
    return "form"


def check(chrome, bridge, path, kind):
    """The three moments of a shared page. Returns (ok, details)."""
    a, b = chrome.tab(Door(bridge.url, AUTH, path)), chrome.tab(Door(bridge.url, AUTH, path))
    out, texts = {}, {}
    seen = lambda who, text: [w for w in WORDS[who] + [NAMES[who]] if w in text and w not in texts["start"]]
    try:
        a.open()
        texts["start"] = norm(a.text())
        out["a1"] = act(a, kind, "A")
        time.sleep(1.5)   # the writes go (a little after typing)
        texts["before"] = norm(a.text())
        out["changed"] = texts["before"] != texts["start"]
        a.open()
        texts["after"] = norm(a.text())
        seen_a = seen("A", texts["before"])
        out["kept"] = out["changed"] and (texts["after"] == texts["before"] or
                                          bool(seen_a) and all(w in texts["after"] for w in seen_a))
        # the other: she opens the page now, adds; the first one opens it again
        b.open()
        out["b"] = act(b, kind, "B")
        time.sleep(1.5)
        texts["hers"] = norm(b.text())
        seen_b = seen("B", texts["hers"])
        out["live"] = bool(wait_until(lambda: norm(a.text()) == texts["hers"], 8))
        a.open()
        texts["a_reopened"] = norm(a.text())
        out["other_shows"] = texts["hers"] != texts["after"] and (texts["a_reopened"] == texts["hers"] or
                                                                  bool(seen_b) and all(w in texts["a_reopened"] for w in seen_b))
        # her page has not seen what the first adds now (unless it listens): nobody's change lost
        out["c"] = act(a, kind, "C")
        time.sleep(2.0)
        texts["c"] = norm(a.text())
        seen_c = seen("C", texts["c"])
        a.open()
        b.open()
        texts["last_a"], texts["last_b"] = norm(a.text()), norm(b.text())
        # markup shown as words (03/12: « <b>Solde de chacun</b><div class="row between">… » on screen)
        out["raw_markup"] = re.findall(r"</?(?:b|i|div|span|strong|em|p|br|li|ul|small|td|tr)\b[^>]{0,40}>?", texts["last_a"])[:5]
        words = seen_a + seen_b + seen_c
        if kind == "scores" and out["a1"] == "form":
            # the rounds: each person's points in every field, 12 + 7 + 5 somewhere (team names are settings)
            total = sum(int(NUMS[w]) for w in "ABC")
            lost = [] if re.search(rf"(?<![\d,.]){total}(?![\d,.])", texts["last_a"]) else ["total"]
        elif words:
            lost = [w for w in words if w not in texts["last_a"]]
        elif out["a1"] == "taps":
            lost = [] if re.search(rf"(?<![\d,.]){TAPS['A'] + TAPS['B'] + TAPS['C']}(?![\d,.])", texts["last_a"]) else ["count"]
        else:   # numbers only (scores): each typed in every field, so 12 + 7 + 5 somewhere
            total = sum(int(NUMS[w]) for w in "ABC")
            lost = [] if re.search(rf"(?<![\d,.]){total}(?![\d,.])", texts["last_a"]) else ["total"]
        out["none_lost"] = texts["last_a"] == texts["last_b"] and not lost and texts["last_a"] != texts["hers"]
        out["lost"] = lost
        out["errors"] = (a.errors() + b.errors())[:3]
        out["refusals"] = a.eval("window.Bip && Bip.store ? Bip.store.refusals : null")
        out["texts"] = {k: v[:1500] for k, v in texts.items()}
    finally:
        a.close()
        b.close()
    ok = bool(out.get("kept") and out.get("other_shows") and out.get("none_lost") and not out.get("raw_markup"))
    return ok, out


def bench_key() -> str:
    """BENCH_KEY_FILE (a plain key, or a lab-model.json-shaped {"key": ...}); else lab_key.sh's lane's file
    (BIPAGENTS_LAB_MODEL_FILE), so a bench run under lab_key.sh uses the key it was given. Never printed."""
    key_file = Path(os.environ.get("BENCH_KEY_FILE") or os.environ.get("BIPAGENTS_LAB_MODEL_FILE") or "/nonexistent")
    text = key_file.read_text().strip() if key_file.exists() else ""
    if text.startswith("{"):
        return str(json.loads(text).get("key") or "").strip()
    return text


@pytest.mark.skipif(CHROME is None, reason="no Chromium")
def test_bench(bridges):
    models = [m for m in os.environ.get("BENCH_MODELS", "glm,deepseek,spark").split(",") if m]
    key = bench_key()
    plan = os.environ.get("BENCH_PLAN", ",".join(PLAN)).split(",")
    bridge = bridges.new()
    if os.environ.get("BENCH_PAGE_CHROME"):   # the layout check on, as on a place
        bridge.env_extra["BIP_PAGE_CHROME"] = os.environ["BENCH_PAGE_CHROME"]
    bridge.start()
    give_token(bridge)
    listed = {t["name"]: t for t in rpc(bridge, "tools/list").json()["result"]["tools"]}["create_page"]
    tools = [{"type": "function", "function": {"name": "create_page", "description": listed["description"],
                                               "parameters": listed["inputSchema"]}}]
    results, lock = [], threading.Lock()
    chrome = Chrome()

    replay = {}
    if os.environ.get("BENCH_REPLAY"):
        # the pages of an earlier run, checked again (no model call): `<model>-<n>-<kind>.html`
        for f in sorted(Path(os.environ["BENCH_REPLAY"]).glob("*.html")):
            m, n, k = f.stem.split("-", 2)
            replay[(m, int(n), k)] = f.read_text()

    def run(model, n, kind):
        started = time.time()
        if replay:
            html = replay.get((model, n, kind))
            result = call(bridge, "create_page", {"html": html, "title": f"{kind} {model} {n}"}) if html else None
            text = result["content"][0]["text"] if result else ""
            path = text.split("MEDIA:")[1].split()[0] if "MEDIA:" in text else None
            row = {"model": model, "n": n, "kind": kind, "usage": {"in": 0, "out": 0, "calls": 0}, "notes": ["replay"],
                   "path": path, "turns": 0}
            if path:
                with lock:
                    try:
                        row["ok"], row["check"] = check(chrome, bridge, path, kind)
                    except Exception as e:
                        row["ok"], row["check"] = False, {"harness": str(e)[:200]}
            else:
                row["ok"] = False
            row["seconds"], row["usd"] = round(time.time() - started), 0.0
            with lock:
                results.append(row)
                print("BENCHJSON " + json.dumps(row, ensure_ascii=False), flush=True)
            return
        # a turn that ends without a page (the model said it made one, or asked): the person asks again, twice at most
        usage, notes, tries = {"in": 0, "out": 0, "calls": 0}, [], 0
        path = None
        while path is None and tries < 3:
            tries += 1
            path, used, said = turn(bridge, model, kind, key, tools)
            usage = {k: usage[k] + used[k] for k in usage}
            notes += said
        row = {"model": model, "n": n, "kind": kind, "usage": usage, "notes": notes, "seconds": 0, "path": path, "turns": tries}
        if path:
            try:
                with lock:   # one page in the browser at a time: two tabs each
                    row["ok"], row["check"] = check(chrome, bridge, path, kind)
            except Exception as e:  # a page that broke the harness
                row["ok"], row["check"] = False, {"harness": str(e)[:200]}
            page = path.rsplit("/", 1)[1][:-5]
            source = bridge.state_dir / "agent-pages" / "wellness" / f"{page}.source"
            row["source"] = source.read_text() if source.exists() else ""
        else:
            row["ok"] = False
        row["seconds"] = round(time.time() - started)
        price = PRICES[model]
        row["usd"] = round(usage["in"] * price[0] / 1e6 + usage["out"] * price[1] / 1e6, 4)
        with lock:
            results.append(row)
            print("BENCHJSON " + json.dumps(row, ensure_ascii=False), flush=True)

    threads = []
    for model in models:
        jobs = [(model, n, kind) for n, kind in enumerate(plan)]
        if model == "spark":   # one request at a time on Alex's machine
            t = threading.Thread(target=lambda jobs=jobs: [run(*j) for j in jobs])
            threads.append(t)
        else:
            for chunk in (jobs[0::3], jobs[1::3], jobs[2::3]):
                threads.append(threading.Thread(target=lambda chunk=chunk: [run(*j) for j in chunk]))
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    chrome.close()
    for model in models:
        mine = [r for r in results if r["model"] == model]
        print(f"BENCHSUM {model}: {sum(r['ok'] for r in mine)}/{len(mine)} ok, {sum(1 for r in mine if r['path'])} pages, "
              f"${sum(r['usd'] for r in mine):.3f}, " +
              ", ".join(f"{k}: {sum(r['ok'] for r in mine if r['kind'] == k)}/{sum(1 for r in mine if r['kind'] == k)}"
                        for k in REQUESTS), flush=True)


# What a page looks like, measured in the browser: its fonts and grounds as drawn, its own colours, the kit's parts it
# uses, and whether boxes stand side by side at 390 px.
LOOK_JS = r"""(() => {
  const seen = el => { const r = el.getBoundingClientRect(), s = getComputedStyle(el);
    return r.width > 0 && r.height > 0 && s.display !== 'none' && s.visibility !== 'hidden'; };
  const els = [...document.body.querySelectorAll('*')].filter(el => !/^(SCRIPT|STYLE|BR)$/.test(el.tagName) && seen(el));
  const own = el => [...el.childNodes].some(n => n.nodeType === 3 && n.nodeValue.trim());
  const fonts = new Set(), grounds = new Set();
  for (const el of els) {
    const s = getComputedStyle(el);
    if (own(el)) fonts.add(s.fontFamily.split(',')[0].replace(/["']/g, '').trim());
    if (s.backgroundImage !== 'none') grounds.add('image');
    else if (!/rgba\(0, 0, 0, 0\)|transparent/.test(s.backgroundColor)) grounds.add(s.backgroundColor);
  }
  const body = getComputedStyle(document.body), html = getComputedStyle(document.documentElement);
  const parts = ['card','kpi','chip','note','big','grid','row','table-wrap','timeline','check','tabs','bar','flow','diagram','sub','best','field','toggle']
    .filter(c => document.querySelector('.' + c));
  if (document.querySelector('svg.bip-chart, .bip-chart, [id] > svg')) parts.push('chart');
  const blocks = els.filter(el => { const r = el.getBoundingClientRect(); return r.width > 60 && r.height > 30 && r.width < innerWidth * 0.7; });
  const side = blocks.some(a => blocks.some(b => a !== b && !a.contains(b) && !b.contains(a) &&
    Math.abs(a.getBoundingClientRect().top - b.getBoundingClientRect().top) < 4 && Math.abs(a.getBoundingClientRect().left - b.getBoundingClientRect().left) > 40));
  const h1 = document.querySelector('h1');
  return {fonts: [...fonts].slice(0, 6), h1: h1 ? getComputedStyle(h1).fontFamily.split(',')[0].replace(/["']/g, '') : '',
          ground: body.backgroundImage !== 'none' ? 'image' : body.backgroundColor, grounds: grounds.size, parts, side};
})()"""
CHECK_JS = (ROOT / "bridge-rs/assets/page_check.js").read_text()


def look_of(source):
    """What the page's own code changes of the kit's look (its source): fonts, ground, colours, dark mode."""
    css = " ".join(re.findall(r"<style[^>]*>(.*?)</style>", source, re.S) + re.findall(r'style="([^"]*)"', source))
    fonts = sorted({f.strip()[:40] for f in re.findall(r"font-family\s*:\s*([^;}]+)", css) if "var(--font)" not in f})
    ground = bool(re.search(r"(^|[}\s,])(body|html|:root)[^{]*\{[^}]*(background|--bg\s*:)", css))
    colours = len(set(re.findall(r"#[0-9a-fA-F]{3,8}\b|rgba?\([^)]*\)|hsla?\([^)]*\)|oklch\([^)]*\)", css)))
    return {"own_fonts": fonts, "own_ground": ground, "own_colours": colours,
            "dark_rule": "prefers-color-scheme" in source, "style_chars": len(css)}


def recheck(tab):
    """The final page checked again as the bridge does (page_check.js), at 390 px light, 390 px dark, 820 px light."""
    out = {}
    for label, width, dark in (("390", 390, False), ("390 dark", 390, True), ("820", 820, False)):
        tab.send("Emulation.setDeviceMetricsOverride", {"width": width, "height": 900, "deviceScaleFactor": 1, "mobile": width < 600})
        tab.send("Emulation.setEmulatedMedia", {"features": [{"name": "prefers-color-scheme", "value": "dark" if dark else "light"}]})
        tab.open(wait=1.0)
        found = tab.eval("(() => { const t = document.createElement('script'); t.textContent = " + json.dumps(CHECK_JS) +
                         "; document.head.appendChild(t); __bipCheck(); const p = document.getElementById('bip-check');"
                         " return p ? JSON.parse(p.textContent) : null; })()") or {}
        out[label] = {k: found.get(k) for k in ("wide", "cut", "overlap", "split", "markup", "low") if found.get(k)}
        if found.get("page", 0) > width + 2 and not found.get("wide"):
            out[label]["scrolls"] = found["page"]
    tab.send("Emulation.setEmulatedMedia", {"features": [{"name": "prefers-color-scheme", "value": "light"}]})
    return out


def shoot(tab, where):
    """The page at 390 px, light then dark, its first 1 100 px (what the planche shows)."""
    tab.send("Emulation.setDeviceMetricsOverride", {"width": 390, "height": 844, "deviceScaleFactor": 1, "mobile": True})
    for scheme in ("light", "dark"):
        tab.send("Emulation.setEmulatedMedia", {"features": [{"name": "prefers-color-scheme", "value": scheme}]})
        tab.open(wait=1.2)
        height = min(1100, int(tab.eval("document.documentElement.scrollHeight") or 844))
        shot = tab.send("Page.captureScreenshot", {"format": "png", "captureBeyondViewport": True,
                                                   "clip": {"x": 0, "y": 0, "width": 390, "height": height, "scale": 1}})
        Path(f"{where}-{scheme}.png").write_bytes(__import__("base64").b64decode(shot["data"]))


@pytest.mark.skipif(CHROME is None or not os.environ.get("BENCH_DESIGN"), reason="the design bench: BENCH_DESIGN=1")
def test_design_bench(bridges):
    models = [m for m in os.environ.get("BENCH_MODELS", "glm,deepseek,spark").split(",") if m]
    key = bench_key()
    label = os.environ.get("BENCH_LABEL", "run")
    out = Path(os.environ.get("BENCH_OUT", "bench-design"))
    out.mkdir(parents=True, exist_ok=True)
    budget = float(os.environ.get("BENCH_MAX_USD", "0.5"))
    plan = os.environ.get("BENCH_PLAN", ",".join(DESIGN)).split(",")
    bridge = bridges.new()
    if os.environ.get("BENCH_PAGE_CHROME"):
        bridge.env_extra["BIP_PAGE_CHROME"] = os.environ["BENCH_PAGE_CHROME"]
    bridge.start()
    give_token(bridge)
    listed = {t["name"]: t for t in rpc(bridge, "tools/list").json()["result"]["tools"]}["create_page"]
    description = listed["description"]
    if os.environ.get("BENCH_DESCRIPTION"):
        description = Path(os.environ["BENCH_DESCRIPTION"]).read_text()
    tools = [{"type": "function", "function": {"name": "create_page", "description": description,
                                               "parameters": listed["inputSchema"]}}]
    results, lock, spent = [], threading.Lock(), [0.0]
    chrome = Chrome()

    def run(model, n, kind):
        with lock:
            if spent[0] >= budget:
                print(f"BENCHSKIP {model} {kind}: budget ${spent[0]:.3f} reached", flush=True)
                return
        started = time.time()
        path, used, notes = turn(bridge, model, kind, key, tools)
        price = PRICES[model]
        usd = round(used["in"] * price[0] / 1e6 + used["out"] * price[1] / 1e6, 4)
        row = {"label": label, "model": model, "n": n, "kind": kind, "path": path, "calls": used["calls"],
               "pages_made": len(used["checks"]), "first_check": (used["checks"] or [""])[0],
               "last_check": (used["checks"] or [""])[-1], "notes": notes[:6], "usd": usd,
               "tokens": {"in": used["in"], "out": used["out"]}}
        if path:
            page = path.rsplit("/", 1)[1][:-5]
            agent = path.split("/")[3]
            source = bridge.state_dir / "agent-pages" / agent / f"{page}.source"
            row["source"] = source.read_text() if source.exists() else ""
            row["look_source"] = look_of(row["source"])
            (out / f"{label}-{model}-{n}-{kind}.html").write_text(row["source"])
            with lock:   # one page in the browser at a time
                tab = chrome.tab(Door(bridge.url, AUTH, path))
                try:
                    tab.open()
                    row["look"] = tab.eval(LOOK_JS)
                    shoot(tab, out / f"{label}-{model}-{n}-{kind}")
                    row["final"] = recheck(tab)
                except Exception as e:  # a page that broke the harness
                    row["harness"] = str(e)[:200]
                finally:
                    tab.close()
        row["seconds"] = round(time.time() - started)
        with lock:
            spent[0] += usd
            results.append(row)
            print("BENCHJSON " + json.dumps(row, ensure_ascii=False), flush=True)

    threads = []
    for model in models:
        jobs = [(model, n, kind) for n, kind in enumerate(plan)]
        if model == "spark":   # one request at a time on Alex's machine
            threads.append(threading.Thread(target=lambda jobs=jobs: [run(*j) for j in jobs]))
        else:   # two at a time per model (the router's 25 a minute, the check's two browsers)
            for chunk in (jobs[0::2], jobs[1::2]):
                threads.append(threading.Thread(target=lambda chunk=chunk: [run(*j) for j in chunk]))
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    chrome.close()
    (out / f"{label}.json").write_text(json.dumps(results, ensure_ascii=False, indent=1))
    print(f"BENCHCOST {label}: ${spent[0]:.4f}", flush=True)
