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

The lab key (~/.config/bipagents-dev/lab-model.json, Alex's, the token lab's: EUrouter) is read from BENCH_KEY_FILE,
never printed; the Spark (Alex's own model) needs none. Test requests only, no personal data. One line per run
`BENCHJSON {...}` on stdout (its page included), a summary at the end."""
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
}
# 10 runs per model: the four pages
PLAN = ["compteur", "compteur", "courses", "courses", "courses", "depenses", "depenses", "depenses", "scores", "scores"]
SYSTEM = ("Tu es « Vie », l'agent du quotidien d'une famille dans l'app BipAgents. Tu réponds en français. Tes réponses "
          "sont du Markdown que l'app affiche. Cette conversation est partagée avec la famille. Aujourd'hui : dimanche "
          "29 novembre 2026.\n{rule}")
WORDS = {"A": ["Lait", "Pizza", "Alex"], "B": ["Pain", "Essence", "Léa"], "C": ["Oeufs", "Glaces", "Sam"]}
NUMS = {"A": "12", "B": "7", "C": "5"}
TAPS = {"A": 3, "B": 2, "C": 1}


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
    messages = [{"role": "system", "content": SYSTEM.format(rule=visual_rule())}, {"role": "user", "content": REQUESTS[kind]}]
    usage = {"in": 0, "out": 0, "calls": 0}
    path, notes, nudged = None, [], False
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
BUTTONS_JS = """(re) => [...document.querySelectorAll('button,[role=button],input[type=button],input[type=submit]')].map((b, i) => {
  const r = b.getBoundingClientRect(); return {i, text: (b.innerText || b.value || b.getAttribute('aria-label') || '').trim(),
  shown: r.width > 0 && r.height > 0 && !b.disabled}; }).filter(b => b.shown && new RegExp(re, 'i').test(b.text))"""
ADD = r"ajout|add|enregistr|valid|^ok$|noter|nouvel|nouveau|^\+$|^＋$|➕"
PLUS = r"^\s*(\+|＋|➕)\s*1?\s*$|\+1|plus un|ajouter un verre|un verre|^\+"
NUMERIC = re.compile(r"montant|€|prix|points?|score|somme|combien|nombre|quantit|qty|total", re.I)


def act(tab, kind, who):
    """What a person does on the page: type in its fields and add, or tap its « + ». Returns how."""
    fields = tab.eval(FIELDS_JS) or []
    if kind == "compteur" or not fields:
        plus = tab.eval(f"({BUTTONS_JS})({json.dumps(PLUS)})") or tab.eval(f"({BUTTONS_JS})({json.dumps(ADD)})") or []
        if plus:
            for _ in range(TAPS[who]):
                tab.tap("button,[role=button],input[type=button],input[type=submit]", plus[0]["i"])
            return "taps"
        if not fields:
            return "nothing to do"
    words = iter(WORDS[who])
    for f in fields:
        if f["tag"] == "SELECT":
            tab.eval(f"""(() => {{ const s = document.querySelectorAll('input,textarea,select')[{f['i']}];
                s.selectedIndex = Math.min(s.options.length - 1, {"ABC".index(who)}); s.dispatchEvent(new Event('input', {{bubbles: true}}));
                s.dispatchEvent(new Event('change', {{bubbles: true}})); }})()""")
            continue
        tab.tap("input,textarea,select", f["i"])
        tab.eval(f"document.querySelectorAll('input,textarea,select')[{f['i']}].select && document.querySelectorAll('input,textarea,select')[{f['i']}].select()")
        numeric = f["type"] == "number" or f["mode"] in ("numeric", "decimal") or NUMERIC.search(f["label"] or "")
        tab.type(NUMS[who] if numeric else next(words, WORDS[who][0]))
    add = tab.eval(f"({BUTTONS_JS})({json.dumps(ADD)})") or []
    if add:
        tab.tap("button,[role=button],input[type=button],input[type=submit]", add[0]["i"])
    else:
        tab.key("Enter")
    time.sleep(0.5)
    return "form"


def check(chrome, bridge, path, kind):
    """The three moments of a shared page. Returns (ok, details)."""
    a, b = chrome.tab(Door(bridge.url, AUTH, path)), chrome.tab(Door(bridge.url, AUTH, path))
    out = {}
    try:
        a.open()
        start = norm(a.text())
        out["a1"] = act(a, kind, "A")
        time.sleep(1.5)   # the writes go (a little after typing)
        before = norm(a.text())
        a.open()
        after = norm(a.text())
        out["kept"] = after == before and after != start
        # the other: she opens the page now, adds; the first one opens it again
        b.open()
        out["b"] = act(b, kind, "B")
        time.sleep(1.5)
        hers = norm(b.text())
        out["live"] = bool(wait_until(lambda: norm(a.text()) == hers, 8))
        a.open()
        out["other_shows"] = norm(a.text()) == hers and hers != after
        # her page has not seen what the first adds now (unless it listens): nobody's change lost
        out["c"] = act(a, kind, "C")
        time.sleep(2.0)
        a.open()
        b.open()
        last_a, last_b = norm(a.text()), norm(b.text())
        if out["a1"] == "form":
            lost = [w for w in (WORDS["A"][0], WORDS["B"][0], WORDS["C"][0]) if w not in last_a]
        else:
            lost = [] if re.search(rf"(?<![\d,.]){TAPS['A'] + TAPS['B'] + TAPS['C']}(?![\d,.])", last_a) else ["count"]
        out["none_lost"] = last_a == last_b and not lost and last_a != hers
        out["lost"] = lost
        out["errors"] = (a.errors() + b.errors())[:3]
        out["refusals"] = a.eval("window.Bip && Bip.store ? Bip.store.refusals : null")
        out["texts"] = [start[:300], before[:300], hers[:300], last_a[:300]]
    finally:
        a.close()
        b.close()
    ok = bool(out.get("kept") and out.get("other_shows") and out.get("none_lost"))
    return ok, out


@pytest.mark.skipif(CHROME is None, reason="no Chromium")
def test_bench(bridge):
    models = [m for m in os.environ.get("BENCH_MODELS", "glm,deepseek,spark").split(",") if m]
    key = Path(os.environ["BENCH_KEY_FILE"]).read_text().strip() if os.environ.get("BENCH_KEY_FILE") else ""
    plan = os.environ.get("BENCH_PLAN", ",".join(PLAN)).split(",")
    give_token(bridge)
    listed = {t["name"]: t for t in rpc(bridge, "tools/list").json()["result"]["tools"]}["create_page"]
    tools = [{"type": "function", "function": {"name": "create_page", "description": listed["description"],
                                               "parameters": listed["inputSchema"]}}]
    results, lock = [], threading.Lock()
    chrome = Chrome()

    def run(model, n, kind):
        started = time.time()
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
