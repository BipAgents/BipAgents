/* The bridge's layout check of an agent's page (page_check.rs): put first in the page's head, it notes the page's
   JS errors, then once the page has drawn itself measures what a person would see broken at this width and replaces
   the document with its findings (JSON in <pre id="bip-check">), read from Chromium's --dump-dom. Never shipped to a
   person: only the copy the checker opens carries it. */
(function () {
  // the check's own token (the frame keeps only reports that carry it), then this script gone from the page: the
  // page's own script can't read it to post a « clean » report first; the frame as it is now, before the page runs
  var TOKEN = "__BIP_CHECK_TOKEN__", frameWin = window.parent, self = document.currentScript;
  if (self) self.remove();
  // a dialog or a print stops the page in this browser (no report): none in this copy, from the start (relecture 3)
  window.alert = window.print = function () {};
  window.confirm = function () { return false; };
  window.prompt = function () { return null; };
  var errors = [];
  addEventListener("error", function (e) { errors.push(String(e.message || e.type).slice(0, 120)); });
  addEventListener("unhandledrejection", function (e) { errors.push(String(e.reason && e.reason.message || e.reason).slice(0, 120)); });
  function words(el) { return (el.innerText || el.textContent || "").replace(/\s+/g, " ").trim(); }
  function name(el) {
    var cls = typeof el.className === "string" && el.className.trim() ? "." + el.className.trim().split(/\s+/).slice(0, 2).join(".") : "";
    var text = words(el);
    return "<" + el.tagName.toLowerCase() + cls + ">" + (text ? " « " + (text.length > 48 ? text.slice(0, 47) + "…" : text) + " »" : "");
  }
  function scrolls(el) {
    // inside a box meant to scroll sideways (a .table-wrap, a wide diagram): nothing is lost there
    for (var p = el.parentElement; p && p !== document.body; p = p.parentElement) {
      var o = getComputedStyle(p).overflowX;
      if (o === "auto" || o === "scroll") return true;
    }
    return false;
  }
  function seen(el, s) {
    if (s.display === "none" || s.visibility === "hidden" || el.closest("[hidden],[aria-hidden=true],svg,.map-live")) return false;
    var r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }
  // Text a person can't read on its ground (Alex 30/11: a page's look is free, so the check says when it fails in
  // light or in dark): the text's colour over the backgrounds under it, down to the canvas, as WCAG's contrast ratio.
  // Under 2:1 is unreadable (dark ink on a dark ground: ~1.2). The kit's status colours (--good, --warn, --bad: its
  // orange on a tinted ground goes down to 1.7 in light) are its own choice, not the page's: not measured, nor a
  // ground that is a picture or a gradient, text with a shadow or clipped to its background.
  var MIN_CONTRAST = 2, paint = null, colours = {};
  function rgba(css) {
    // any CSS colour (color-mix, oklch… as Chromium serializes them) in sRGB bytes, through a canvas
    if (colours[css]) return colours[css];
    if (!paint) { var cv = document.createElement("canvas"); cv.width = cv.height = 1; paint = cv.getContext("2d", { willReadFrequently: true }); }
    paint.clearRect(0, 0, 1, 1); paint.fillStyle = "#000"; paint.fillStyle = css; paint.fillRect(0, 0, 1, 1);
    var d = paint.getImageData(0, 0, 1, 1).data;
    return (colours[css] = [d[0], d[1], d[2], d[3] / 255]);
  }
  function over(top, under) {
    var a = top[3];
    return [top[0] * a + under[0] * (1 - a), top[1] * a + under[1] * (1 - a), top[2] * a + under[2] * (1 - a), 1];
  }
  function luminance(c) {
    var v = c.slice(0, 3).map(function (x) { x /= 255; return x <= 0.03928 ? x / 12.92 : Math.pow((x + 0.055) / 1.055, 2.4); });
    return 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
  }
  function hex(c) { return "#" + c.slice(0, 3).map(function (x) { return ("0" + Math.round(x).toString(16)).slice(-2); }).join(""); }
  // each background from the element up to the first opaque one, over the canvas (dark in dark mode unless the page
  // says it is light only); null: a ground that can't be measured
  function ground(el, canvas) {
    var layers = [];
    for (var n = el; n; n = n.parentElement) {
      var s = getComputedStyle(n);
      if (s.backgroundImage !== "none" || s.backgroundClip === "text") return null;
      var c = rgba(s.backgroundColor);
      if (c[3] > 0) { layers.push(c); if (c[3] >= 1) break; }
    }
    var under = canvas;
    for (var i = layers.length - 1; i >= 0; i--) under = over(layers[i], under);
    return under;
  }
  function unreadable(texts) {
    var low = [], probe = document.createElement("i");
    probe.style.cssText = "position:absolute;background:Canvas";
    document.documentElement.appendChild(probe);
    var canvas = rgba(getComputedStyle(probe).backgroundColor);
    var root = getComputedStyle(document.documentElement), status = ["--good", "--warn", "--bad"].map(function (v) {
      probe.style.color = root.getPropertyValue(v).trim() || "transparent";
      return getComputedStyle(probe).color;
    });
    probe.remove();
    for (var i = 0; i < texts.length && low.length < 5; i++) {
      var el = texts[i][0], s = getComputedStyle(el);
      if (s.textShadow !== "none" || el.disabled || el.closest(".map-card") || status.indexOf(s.color) >= 0) continue;
      // a mark alone (« ✓ » of a box not ticked yet, white on white until it is): drawn hidden on purpose
      var t = words(el);
      if (t.length <= 2 && !/[\p{L}\p{N}]/u.test(t)) continue;
      var under = ground(el, canvas);
      if (!under) continue;
      var ink = over(rgba(s.webkitTextFillColor || s.color), under);
      var a = luminance(ink), b = luminance(under), ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
      if (ratio < MIN_CONTRAST) low.push(name(el) + " (text " + hex(ink) + " on " + hex(under) + ", " + ratio.toFixed(1) + ":1)");
    }
    return low;
  }
  function check() {
    var width = innerWidth, wide = [], cut = [], overlap = [], empty = [], all = document.body ? document.body.querySelectorAll("*") : [];
    var texts = [], stored = !!(window.Bip && Bip.store);
    for (var i = 0; i < all.length; i++) {
      var el = all[i], s = getComputedStyle(el);
      if (/^(SCRIPT|STYLE|TEMPLATE|BR)$/.test(el.tagName) || !seen(el, s)) continue;
      var r = el.getBoundingClientRect();
      if ((r.right > width + 1 || r.left < -1) && !scrolls(el) && s.position !== "fixed") {
        var up = el.parentElement, pr = up && up.getBoundingClientRect();
        // only the outermost: its children overflow with it
        if (!pr || up === document.body || !(pr.right > width + 1 || pr.left < -1)) wide.push(name(el) + " " + Math.round(r.width) + " px");
      }
      var own = false;
      for (var c = el.firstChild; c; c = c.nextSibling) if (c.nodeType === 3 && c.nodeValue.trim()) { own = true; break; }
      var hides = /hidden|clip/.test(s.overflowX) || s.textOverflow === "ellipsis";
      if (own && hides && el.scrollWidth > el.clientWidth + 2 && el.clientWidth > 0) cut.push(name(el));
      if (own && /hidden|clip/.test(s.overflowY) && el.scrollHeight > el.clientHeight * 1.3 + 4) cut.push(name(el));
      // its line boxes (a word run over two lines is two boxes, not the block they span)
      if (own && s.position !== "absolute" && s.position !== "fixed" && texts.length < 400) texts.push([el, [].slice.call(el.getClientRects())]);
      // a page that keeps its data in its store draws it once the store answers (none here): not empty for that
      if (!stored && (/\b(card|kpi|tab)\b/.test(el.className) || /^(SECTION|TABLE|UL|OL)$/.test(el.tagName))) {
        if (!words(el) && !el.querySelector("img,svg,canvas,input,select,textarea,button,video,audio,iframe")) empty.push(name(el));
      }
    }
    for (var a = 0; a < texts.length && overlap.length < 5; a++) for (var b = a + 1; b < texts.length; b++) {
      var x = texts[a], y = texts[b];
      if (x[0].contains(y[0]) || y[0].contains(x[0])) continue;
      var hit = x[1].some(function (p) { return y[1].some(function (q) {
        return Math.min(p.right, q.right) - Math.max(p.left, q.left) > 4 && Math.min(p.bottom, q.bottom) - Math.max(p.top, q.top) > 4;
      }); });
      if (hit) { overlap.push(name(x[0]) + " / " + name(y[0])); break; }
    }
    // a number broken over two lines (« 12 345,6 » / « 7 € »: two numbers to the eye), and markup shown as words
    var split = [], markup = [], walk = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT), t, seenNodes = 0;
    while ((t = walk.nextNode()) && seenNodes < 600) {
      var up2 = t.parentElement;
      if (!up2 || /^(SCRIPT|STYLE|TEXTAREA|PRE|CODE)$/.test(up2.tagName) || up2.closest("svg") || !t.data.trim()) continue;
      seenNodes++;
      if (/<\/?[a-z][a-z0-9]*(\s+[a-z-]+=|\s*\/?>)/i.test(t.data) && markup.length < 3) markup.push(name(up2));
      var re = /\d[\d\u00a0\u202f\u2009 ,.]*\d/g, m2;
      while ((m2 = re.exec(t.data)) && split.length < 3) {
        var top = null, broken = false;
        for (var k = m2.index; k < m2.index + m2[0].length; k++) {
          if (!/\d/.test(t.data[k])) continue;
          var rg = document.createRange(); rg.setStart(t, k); rg.setEnd(t, k + 1);
          var b2 = rg.getBoundingClientRect();
          if (!b2.width) continue;
          if (top !== null && Math.abs(b2.top - top) > 4) { broken = true; break; }
          top = b2.top;
        }
        if (broken) split.push(name(up2));
      }
    }
    var low = unreadable(texts);
    // the first button pressed once: what breaks at the first tap (a script error) is heard too, and what it writes
    // past the store's limits (no person pressed it: its writes wait in the page, store.js, never sent from here)
    var first = document.querySelector("button:not([disabled])");
    if (first) try { first.click(); } catch (e) { errors.push(String(e && e.message || e).slice(0, 120)); }
    var refused = window.Bip && Bip.store && Array.isArray(Bip.store.refusals) ? Bip.store.refusals.slice(0, 5).map(String) : [];
    var out = {
      width: width, page: document.documentElement.scrollWidth, height: document.documentElement.scrollHeight, wide: wide.slice(0, 5), cut: cut.slice(0, 5),
      overlap: overlap, empty: empty.slice(0, 5), errors: errors.slice(0, 5), text: words(document.body || document.documentElement).length,
      split: split, markup: markup, refused: refused, low: low,
      exo: [].filter.call(document.querySelectorAll("[data-exo]"), function (e) { return !e.querySelector(".bip-exo"); }).slice(0, 5).map(function (e) { return e.dataset.exo; }),
      dark: matchMedia("(prefers-color-scheme: dark)").matches, token: TOKEN,
    };
    // the checker's frame (page_check.rs) hears it; alone, the page shows it
    if (frameWin !== window) return frameWin.postMessage(out, "*");
    var pre = document.createElement("pre");
    pre.id = "bip-check";
    pre.textContent = JSON.stringify(out);
    document.documentElement.replaceChildren(pre);
  }
  // called by the line the checker puts last in the page: after the kit and the page drew themselves
  window.__bipCheck = check;
})();
