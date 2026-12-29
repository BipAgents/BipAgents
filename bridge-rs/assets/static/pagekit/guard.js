/* BipAgents page guard (pages.rs puts it last in the kit's script, after store.js, before the agent's own scripts):
   every piece of HTML a page inserts while it runs is cleaned first (Alex 03/12: pages are free, so innerHTML is
   allowed again, and made safe here instead of refused). The page's own markup, as the agent wrote it in the file, is
   never touched: only what goes through innerHTML / outerHTML / insertAdjacentHTML / document.write(ln) /
   createContextualFragment / setHTMLUnsafe / parseHTMLUnsafe / DOMParser / execCommand("insertHTML") / srcdoc /
   setAttribute("on…" | "srcdoc" | "href"), in this window and in every same-origin frame it makes.
   Kept: plain and presentational elements (text, lists, tables, buttons and fields, details, progress, canvas, images
   from data: only, links to #…, https:, mailto:, tel:), a safe SVG subset, class (not the kit's parts: map-*, bip-*,
   live, tabs, toggle, field, kpi, diagram, sort), id, data-*, aria-*, a safe inline style (no url(), no position but
   static/relative, no top/left/inset, no transform, no negative margin, no z-index), and an inline handler only when it
   calls one of the page's own functions with plain arguments (onclick="del(3)"). Whatever its classes, an inserted
   element never lies over the page (fixed, sticky, or absolute outside other inserted content: put back in the flow).
   Dropped: scripts, styles, frames, objects, forms, dialogs, popovers, animations, handlers that call anything else,
   javascript: and other links. A script in inserted HTML never runs. The hooks are frozen (not configurable, not
   writable): the page can't take them off, and the originals stay in this closure. */
(function () {
  "use strict";
  var W = window, def = Object.defineProperty, gopd = Object.getOwnPropertyDescriptor;
  var HTML_NS = "http://www.w3.org/1999/xhtml", SVG_NS = "http://www.w3.org/2000/svg";
  var set = function (list) { var o = Object.create(null); list.split(" ").forEach(function (k) { o[k] = 1; }); return o; };
  var KEEP = set("a abbr address article aside b bdi bdo big blockquote br button canvas caption center cite code col " +
    "colgroup data dd del details dfn div dl dt em fieldset figcaption figure footer h1 h2 h3 h4 h5 h6 header hgroup hr " +
    "i img input ins kbd label legend li main mark menu meter nav ol optgroup option output p pre progress q rp rt ruby s " +
    "samp section select small span strong sub summary sup table tbody td textarea tfoot th thead time tr tt u ul var wbr");
  var DROP = set("script style template noscript iframe frame frameset object embed applet math title head meta link base " +
    "form video audio source track map area portal dialog slot xmp plaintext noembed noframes param picture search " +
    "selectedcontent fencedframe");
  var SVG_KEEP = set("svg g path rect circle ellipse line polyline polygon text tspan title desc defs lineargradient " +
    "radialgradient stop clippath mask pattern marker symbol use");
  var GLOBAL = set("class id title lang dir role hidden tabindex translate draggable spellcheck style");
  var PER = {
    a: set("href"), img: set("src alt width height loading decoding"), canvas: set("width height"),
    input: set("type value checked placeholder min max step name disabled readonly inputmode maxlength minlength size"),
    button: set("type value name disabled"), select: set("name multiple disabled size"), option: set("value selected disabled label"),
    optgroup: set("label disabled"), textarea: set("rows cols placeholder name maxlength disabled readonly wrap"),
    label: set("for"), output: set("for name"), progress: set("value max"), meter: set("value min max low high optimum"),
    td: set("colspan rowspan headers"), th: set("colspan rowspan headers scope abbr"), col: set("span"), colgroup: set("span"),
    ol: set("start reversed type"), li: set("value"), details: set("open name"), time: set("datetime"), data: set("value"),
    fieldset: set("disabled name"), del: set("datetime"), ins: set("datetime")
  };
  var SVG_ATTR = set("class id style transform fill stroke stroke-width stroke-linecap stroke-linejoin stroke-dasharray " +
    "stroke-dashoffset stroke-opacity stroke-miterlimit fill-opacity fill-rule clip-rule opacity d x y x1 y1 x2 y2 cx cy r " +
    "rx ry width height points viewbox preserveaspectratio text-anchor dominant-baseline alignment-baseline " +
    "baseline-shift font-size font-weight font-family font-style letter-spacing word-spacing dx dy rotate textlength " +
    "lengthadjust offset stop-color stop-opacity gradientunits gradienttransform spreadmethod fx fy fr markerwidth " +
    "markerheight refx refy orient markerunits patternunits patterncontentunits patterntransform maskunits " +
    "maskcontentunits clippathunits clip-path mask marker-start marker-mid marker-end xmlns version role vector-effect " +
    "visibility display color pathlength paint-order shape-rendering text-rendering focusable href xlink:href " +
    "xmlns:xlink tabindex lang");
  var BLOCKS = set("div p section article header footer aside nav main figure details blockquote pre dl h1 h2 h3 h4 h5 h6 svg fieldset table hgroup address menu");
  var KIT_PARTS = /^(?:map-.*|map|bip-.*|bip|live|tabs?|toggle|field|kpi|diagram|sort|js)$/i;
  var INPUT_TYPES = set("text number checkbox radio range date time datetime-local month week color email tel search url button");
  var SAFE_URL = /^(?:#[^\s]*|https?:\/\/[^\s]*|mailto:[^\s]*|tel:[+0-9 ().-]*)$/i;
  var DATA_IMAGE = /^data:image\/(?:png|jpe?g|gif|webp|avif|bmp);base64,[a-z0-9+\/=\s]*$/i;
  var LOCAL_REF = /^#[\w.:-]{1,80}$/, URL_REF = /^url\(\s*['"]?#[\w.:-]{1,80}['"]?\s*\)$/i;
  // onclick="del(3)" / onchange="done(2, this.checked)" / onclick="return pick('b')": one of the page's own functions
  var ARG = "(?:-?\\d+(?:\\.\\d+)?|'[^'\\\\<>(){};`]{0,80}'|\"[^\"\\\\<>(){};`]{0,80}\"|true|false|null|this|event|" +
    "this\\.(?:checked|value|id|dataset\\.[A-Za-z_$][\\w$]{0,30}))";
  var HANDLER = new RegExp("^\\s*(?:return\\s+)?([A-Za-z_$][\\w$]{0,60})\\s*\\(\\s*(?:" + ARG + "(?:\\s*,\\s*" + ARG + "){0,5})?\\s*\\)\\s*;?\\s*$");
  var fnToString = Function.prototype.toString;
  // execCommand("insertHTML"): no field at all (store.js doesn't see what it inserts, so it could keep it as the page's)
  var FIELDS = set("input textarea select option optgroup button"), noFields = false;

  // only what a person does fires them (never load, error, toggle, animation…, which go off by themselves: review 2)
  var EVENTS = set("onclick ondblclick onchange oninput onkeydown onkeyup");
  function handlerOk(win, value, name0) {
    if (name0 && !EVENTS[String(name0).toLowerCase()]) return false;
    var m = HANDLER.exec(String(value));
    if (!m) return false;
    var name = m[1];
    if (/^(?:eval|Function|setTimeout|setInterval|alert|confirm|prompt|open|close|print|fetch|import|postMessage|stop|focus|blur|Bip)$/.test(name)) return false;
    var f;
    try { f = win[name]; } catch (e) { return false; }
    // the page's own (or one it defines later): never one of the browser's
    if (typeof f === "function") { try { return fnToString.call(f).indexOf("[native code]") < 0; } catch (e) { return false; } }
    return f === undefined;
  }

  // Inline style: parsed by the browser (in the inert document), each longhand kept only if it is in this list (colours,
  // text, spacing, borders, sizes, flex and grid; review 2: no position, shadow, outline, filter, transform…), with no
  // url(), no viewport-sized padding or border (they paint over what is around an inline box), no negative margin.
  var STYLE = /^(?:color|background-color|background-image|background-size|background-repeat|background-position(?:-[xy])?|background-origin|background-clip|opacity|font|font-(?:family|size|weight|style|variant.*|stretch)|line-height|letter-spacing|word-spacing|white-space|word-break|overflow-wrap|hyphens|text-(?:align|align-last|decoration.*|transform|overflow|wrap.*|indent|underline-offset)|vertical-align|direction|unicode-bidi|padding(?:-(?:top|right|bottom|left|inline.*|block.*))?|border(?:-(?:top|right|bottom|left|inline.*|block.*))?(?:-(?:width|style|color))?|border-(?:top-left|top-right|bottom-left|bottom-right|start-start|start-end|end-start|end-end)-radius|border-radius|border-collapse|border-spacing|margin(?:-(?:top|right|bottom|left|inline.*|block.*))?|(?:min-|max-)?(?:width|height|inline-size|block-size)|box-sizing|aspect-ratio|display|flex(?:-.*)?|order|gap|row-gap|column-gap|grid-(?:template.*|auto.*|column.*|row.*|area)|align-(?:items|self|content)|justify-(?:items|self|content)|place-(?:items|self|content)|float|clear|overflow(?:-[xy])?|list-style(?:-type|-position)?|table-layout|caption-side|empty-cells|visibility|cursor|object-fit|object-position|tab-size|font-feature-settings|font-kerning|accent-color|caret-color|text-emphasis.*)$/;
  // an svg's own colours and lines, as in its attributes (SVG_ATTR): without them every chart was black (03/12 to 28/12)
  var SVG_PAINT = /^(?:fill|stroke)(?:-(?:opacity|rule|width|linecap|linejoin|dasharray|dashoffset|miterlimit))?$/;
  function cleanStyle(scratch, value, svg) {
    scratch.removeAttribute("style");
    scratch.setAttribute("style", String(value));
    var st = scratch.style, out = [];
    for (var i = 0; i < st.length; i++) {
      var name = st[i], v = st.getPropertyValue(name), low = v.toLowerCase();
      if (low === "initial" || low === "" || !(STYLE.test(name) || (svg && SVG_PAINT.test(name)))) continue;
      if (/url\s*\(|image-set|expression|\\|javascript:|attr\s*\(|element\s*\(|paint\s*\(/.test(low)) continue;
      if (/^(?:margin|text-indent)/.test(name) && /-|calc|min\(|max\(|clamp|var\(|env\(/.test(low)) continue;
      if (/^(?:padding|border)/.test(name) && !/radius|style|color|collapse/.test(name) &&
          (/v(?:w|h|min|max)|calc|min\(|max\(|clamp|var\(|env\(|%/.test(low) || tooBig(low))) continue;
      if (name === "display" && /contents/.test(low)) continue;
      // an inline box's background follows its font (review 3: font-size 1500px, line-height 0: the whole screen)
      if (name === "font-size" && (/v(?:w|h|min|max)|calc|min\(|max\(|clamp|var\(|env\(|larger/.test(low) || tooBig(low) || (/%/.test(low) && parseFloat(low) > 300))) continue;
      if (name === "line-height" && !(low === "normal" || (/^[\d.]+$/.test(low) && parseFloat(low) >= 1) || (/%$/.test(low) && parseFloat(low) >= 100))) continue;
      if (svg && /^overflow/.test(name)) continue;   // an svg's shapes stay inside it
      out.push(name + ":" + v);
    }
    return out.join(";");
  }
  // a padding or border width past 3em / 48px (what is beyond paints over its neighbours on an inline box)
  function tooBig(v) {
    var m, re = /(-?[\d.]+)(px|em|rem|ch|ex|pt|pc|cm|mm|in|q|lh|rlh)?/g;
    while ((m = re.exec(v))) {
      var n = parseFloat(m[1]), u = m[2] || "px";
      var px = u === "px" ? n : /^(?:em|rem|lh|rlh)$/.test(u) ? n * 16 : u === "ch" || u === "ex" ? n * 8 : u === "pt" ? n * 1.34 : n * 40;
      if (px > 48) return true;
    }
    return false;
  }

  // In place: what may stay of a tree that came from HTML a script inserted (never the page's own markup).
  function scrub(win, root, scratch, light) {
    var kids = [], n;
    for (n = root.firstChild; n; n = n.nextSibling) kids.push(n);
    if (root.content && root.content.nodeType === 11) kids.push(root.content);
    kids.forEach(function (node) {
      if (node.nodeType === 11) { scrub(win, node, scratch, light); return; }
      if (node.nodeType === 8 || node.nodeType === 7 || node.nodeType === 10) { node.parentNode.removeChild(node); return; }
      if (node.nodeType !== 1) return;
      var ns = node.namespaceURI, tag = (node.localName || "").toLowerCase(), svg = ns === SVG_NS;
      // light (an XML document a page parses for its data): elements of other kinds stay, only what could run goes
      if (light && ns !== HTML_NS && !svg) { stripRun(node); scrub(win, node, scratch, light); return; }
      if (svg ? !SVG_KEEP[tag] : ns !== HTML_NS || DROP[tag] || (noFields && FIELDS[tag])) { node.parentNode.removeChild(node); return; }
      if (!svg && !KEEP[tag]) {
        // an element we don't know (a font, a custom tag): its contents stay, cleaned, without it
        scrub(win, node, scratch, light);
        while (node.firstChild) node.parentNode.insertBefore(node.firstChild, node);
        node.parentNode.removeChild(node);
        return;
      }
      var attrs = [].slice.call(node.attributes);
      attrs.forEach(function (a) {
        var name = a.name.toLowerCase(), v = a.value, keep;
        if (/^on/.test(name)) keep = !svg && handlerOk(win, v, name);
        else if (name === "id") keep = /^[\w.:-]{1,100}$/.test(v);
        else if (name === "class") {
          // the kit's parts that place or behave (a map's live layer is absolute over its card, tabs, toggles…):
          // never from inserted HTML; the page's own classes and the kit's text and colour ones stay
          var cls = /^[\w\s-]{0,200}$/.test(v) ? v.split(/\s+/).filter(function (c) { return c && !KIT_PARTS.test(c); }).join(" ") : "";
          if (cls && cls !== v) node.setAttribute("class", cls);
          keep = !!cls;
        }
        else if (name === "style") {
          var s = cleanStyle(scratch, v, svg);
          if (s) { if (s !== v) node.setAttribute("style", s); keep = true; } else keep = false;
        } else if (/^(?:data|aria)-[\w.:-]+$/.test(name)) keep = true;
        else if (svg) {
          keep = !!SVG_ATTR[name] && !/javascript:|data:/i.test(v);
          if (keep && (name === "href" || name === "xlink:href")) keep = LOCAL_REF.test(v.trim());
          if (keep && /url\s*\(/i.test(v)) keep = URL_REF.test(v.trim());
          // the outer <svg> follows its transform in the page (review 2: translate(0,-560) over the page)
          if (keep && name === "transform" && tag === "svg") keep = false;
        } else {
          keep = !!GLOBAL[name] || !!(PER[tag] && PER[tag][name]);
          if (keep && name === "href") keep = safeUrl(v);
          if (keep && name === "src") keep = DATA_IMAGE.test(v.trim());
          if (keep && name === "type" && tag === "input") keep = !!INPUT_TYPES[v.trim().toLowerCase()];
          if (keep && name === "type" && tag === "button") keep = /^button$/i.test(v.trim());
        }
        if (!keep) node.removeAttribute(a.name);
      });
      if (!svg && tag === "button" && !node.hasAttribute("type")) node.setAttribute("type", "button");
      scrub(win, node, scratch, light);
    });
  }

  // what a browser makes of an address (it drops controls and spaces anywhere: « java⇥script: » is javascript:)
  function safeUrl(v) { var u = String(v).replace(/[\u0000-\u0020\u007f]/g, ""); return SAFE_URL.test(u) && !/^javascript:/i.test(u); }
  // an address a script sets (href, xlink:href): the same, or the kit's own map links (bipmaps:)
  function linkOk(v) { return safeUrl(v) || /^bipmaps:/i.test(String(v).replace(/[\u0000-\u0020\u007f]/g, "")); }
  function badScheme(v) { return /^(?:javascript|vbscript|data:(?!image\/))/i.test(String(v).replace(/[\u0000-\u0020\u007f]/g, "")); }
  function stripRun(node) {
    [].slice.call(node.attributes || []).forEach(function (a) {
      if (/^on/i.test(a.name) || (/href$|^src$/i.test(a.name) && badScheme(a.value))) node.removeAttribute(a.name);
    });
  }
  // A whole document a page parsed (DOMParser, parseHTMLUnsafe): its nodes may be adopted into the page.
  function scrubDoc(win, d, scratch) {
    if (!d || !d.documentElement) return;
    var html = !!d.body;
    stripRun(d.documentElement);
    if (html) {
      if (d.head) scrub(win, d.head, scratch);
      stripRun(d.body);
      scrub(win, d.body, scratch);
    } else scrub(win, d.documentElement, scratch, d.documentElement.namespaceURI !== SVG_NS);
  }
  // the accessor of `name` on the prototype chain from `p` (WebKit and Chromium keep innerHTML on Element)
  function owner(p, name) {
    for (; p; p = Object.getPrototypeOf(p)) { var d = gopd(p, name); if (d) return { p: p, d: d }; }
    return null;
  }

  function install(win) {
    try { if (!win || win.__bipGuard === true) return; } catch (e) { return; }
    var E = win.Element && win.Element.prototype, D = win.Document && win.Document.prototype;
    if (!E || !D || !win.DOMParser) return;
    var N = win.Node.prototype, SR = win.ShadowRoot && win.ShadowRoot.prototype;
    var io = owner(win.HTMLElement.prototype, "innerHTML"), oo = owner(win.HTMLElement.prototype, "outerHTML");
    if (!io || !oo || !io.d.set || !oo.d.set) return;
    var inner = io.d, outer = oo.d, srInner = SR && gopd(SR, "innerHTML");
    var adj = E.insertAdjacentHTML, write = D.write, writeln = D.writeln, exec = D.execCommand;
    var parse = win.DOMParser.prototype.parseFromString, ctx = win.Range && win.Range.prototype.createContextualFragment;
    var setUnsafe = E.setHTMLUnsafe, srSetUnsafe = SR && SR.setHTMLUnsafe, parseUnsafe = win.Document.parseHTMLUnsafe;
    // (no variable named after an attribute the Android app makes inert in a page's whole text, scripts included: its
    // assignment became a syntax error and the kit never ran there, Alex's Tricount of 04/12; pages.rs checks it)
    var setAttr = E.setAttribute, setAttrNS = E.setAttributeNS, inlineDoc = win.HTMLIFrameElement && gopd(win.HTMLIFrameElement.prototype, "srcdoc");
    var frameWin = win.HTMLIFrameElement && gopd(win.HTMLIFrameElement.prototype, "contentWindow");
    var frameDoc = win.HTMLIFrameElement && gopd(win.HTMLIFrameElement.prototype, "contentDocument");
    var inert = parse.call(new win.DOMParser(), "", "text/html"), scratch = inert.createElement("div");
    var tplOf = function () { return inert.createElement("template"); };
    var inserted = new win.WeakSet();

    // HTML a script inserts: parsed in an inert template (rows, cells and options keep their place at the top; an SVG
    // parent's children stay SVG), cleaned, then imported node by node into the page (never parsed a second time, so
    // nothing can change meaning on the way: no mXSS). `importNode` is store.js's: the fields in it are the script's.
    function cleaned(html, svgParent) {
      var tpl = tplOf(), src = html == null ? "" : String(html);
      inner.set.call(tpl, svgParent ? "<svg>" + src + "</svg>" : src);
      scrub(win, tpl.content, scratch);
      if (!svgParent) return tpl.content;
      var holder = tpl.content.firstChild, frag = inert.createDocumentFragment();
      if (holder && holder.localName === "svg") while (holder.firstChild) frag.appendChild(holder.firstChild);
      return frag;
    }
    function build(html, svgParent, doc) {
      var frag = (doc || win.document).importNode(cleaned(html, svgParent), true);
      [].forEach.call(frag.querySelectorAll("*"), function (el) { inserted.add(el); });
      // each top-level element paints only inside its own box (shadows, overflow, absolute children: review 2)
      // (block elements only: an inline box ignores it, and a list item's marker or a cell would be cut)
      for (var n = frag.firstChild; n; n = n.nextSibling) if (n.nodeType === 1 && BLOCKS[n.localName]) n.style.setProperty("contain", "paint");
      return frag;
    }
    // as markup, for what only takes a string (document.write, srcdoc, execCommand, parseHTMLUnsafe)
    function markup(html) { return inner.get.call(tplHolder(cleaned(html, false))); }
    var tplHolder = function (frag) { var t = tplOf(); t.content.appendChild(frag); return t; };
    var inSvg = function (el) { return !!el && el.namespaceURI === SVG_NS && el.localName !== "foreignObject"; };
    var guardFrames = function (root) {
      if (!root || !root.getElementsByTagName) return;
      var list = root.localName === "iframe" ? [root] : [].slice.call(root.getElementsByTagName("iframe"));
      list.forEach(function (f) { try { install(frameWin.get.call(f)); } catch (e) {} });
    };
    // Something inserted never lies over the page, whatever made it so (a kit class, the page's own CSS): fixed,
    // sticky, absolute outside an inserted block that paints only in its box, relative with an offset, a transform,
    // a negative margin past a nudge: put back in the flow. Done when it is in the page (a mutation's microtask:
    // before anything is drawn).
    var topOf = function (el) { var t = el; while (t.parentElement && inserted.has(t.parentElement)) t = t.parentElement; return t; };
    var confine = function (root) {
      if (!root || root.nodeType !== 1) return;
      var list = [root].concat([].slice.call(root.getElementsByTagName("*")));
      list.forEach(function (el) {
        if (!inserted.has(el) || (el.namespaceURI === SVG_NS && el.localName !== "svg")) return;   // inside an svg: its own viewport
        var cs = win.getComputedStyle(el), pos = cs.position, top = topOf(el);
        // every inserted box that is not inline paints only inside itself, whatever its tag (review 3: a <b> made
        // flex with height 0 let its 700 px child over the page); a list item keeps its marker inside
        if (!/^(?:inline|contents|none)$/.test(cs.display) && !/paint|strict|content/.test(cs.contain)) {
          el.style.setProperty("contain", "paint");
          if (cs.display === "list-item" && cs.listStylePosition === "outside") el.style.setProperty("list-style-position", "inside");
        }
        var boxed = top !== el && !/^inline/.test(win.getComputedStyle(top).display) && /paint|strict|content/.test(win.getComputedStyle(top).contain);
        var moved = pos === "relative" && ["top", "left", "right", "bottom"].some(function (k) { return !/^(?:auto|0px)$/.test(cs[k]); });
        if (pos === "fixed" || pos === "sticky" || moved || (pos === "absolute" && !boxed)) el.style.setProperty("position", "static", "important");
        if (cs.transform !== "none" || (cs.translate && cs.translate !== "none") || (cs.scale && cs.scale !== "none") || (cs.rotate && cs.rotate !== "none")) {
          ["transform", "translate", "scale", "rotate"].forEach(function (k) { el.style.setProperty(k, "none", "important"); });
        }
        ["margin-top", "margin-left", "margin-right", "margin-bottom"].forEach(function (k) {
          if (parseFloat(cs.getPropertyValue(k)) < -16) el.style.setProperty(k, "0", "important");
        });
      });
    };
    var lock = function (p, name, d) { try { def(p, name, Object.assign({ configurable: false, enumerable: true }, d)); } catch (e) {} };

    var innerSet = function (setter) {
      return function (v) {
        var frag = build(v, inSvg(this), this.ownerDocument);
        setter.call(this, "");
        (this.localName === "template" && this.content ? this.content : this).appendChild(frag);
      };
    };
    lock(io.p, "innerHTML", { get: inner.get, set: innerSet(inner.set) });
    if (srInner) lock(SR, "innerHTML", { get: srInner.get, set: innerSet(srInner.set) });
    lock(oo.p, "outerHTML", { get: outer.get, set: function (v) {
      var p = this.parentNode;
      if (!p || p.nodeType === 9) return outer.set.call(this, "");   // as the browser: an error, or nothing
      p.replaceChild(build(v, inSvg(p), this.ownerDocument), this);
    } });
    lock(E, "insertAdjacentHTML", { writable: false, value: function (where, html) {
      adj.call(this, where, "");   // the browser's own checks (a wrong place, no parent) first
      var w = String(where).toLowerCase(), out = /^(beforebegin|afterend)$/.test(w);
      var frag = build(html, inSvg(out ? this.parentNode : this), this.ownerDocument);
      if (w === "beforebegin") this.parentNode.insertBefore(frag, this);
      else if (w === "afterbegin") this.insertBefore(frag, this.firstChild);
      else if (w === "beforeend") this.appendChild(frag);
      else this.parentNode.insertBefore(frag, this.nextSibling);
    } });
    // document.write: what it writes runs as it is parsed (scripts included): cleaned before, wholly
    var docWrite = function (orig) {
      return function () {
        var s = [].slice.call(arguments).join("");
        return orig.call(this, markup(s));
      };
    };
    lock(D, "write", { writable: false, value: docWrite(write) });
    lock(D, "writeln", { writable: false, value: docWrite(writeln) });
    if (exec) lock(D, "execCommand", { writable: false, value: function (cmd, ui, value) {
      if (/^inserthtml$/i.test(String(cmd))) {
        noFields = true;
        try { value = markup(value); } finally { noFields = false; }
      }
      return exec.call(this, cmd, ui, value);
    } });
    if (ctx) lock(win.Range.prototype, "createContextualFragment", { writable: false, value: function (html) {
      var at = this.startContainer, el = at && at.nodeType === 1 ? at : at && at.parentNode;
      return build(html, inSvg(el), (at && at.ownerDocument) || win.document);
    } });
    lock(win.DOMParser.prototype, "parseFromString", { writable: false, value: function (s, type) {
      var d = parse.call(this, s, type);
      // what a page parses may end in the page (adopted): cleaned whole, whatever its type
      try { scrubDoc(win, d, scratch); } catch (e) {}
      return d;
    } });
    if (setUnsafe) lock(E, "setHTMLUnsafe", { writable: false, value: function (html) { this.innerHTML = html; } });
    if (srSetUnsafe) lock(SR, "setHTMLUnsafe", { writable: false, value: function (html) { this.innerHTML = html; } });
    if (parseUnsafe) lock(win.Document, "parseHTMLUnsafe", { writable: false, value: function (html) {
      var d = parseUnsafe.call(win.Document, markup(html));
      scrubDoc(win, d, scratch);
      return d;
    } });
    if (inlineDoc && inlineDoc.set) lock(win.HTMLIFrameElement.prototype, "srcdoc", { get: inlineDoc.get, set: function (v) { inlineDoc.set.call(this, markup(v)); } });
    // attributes set one by one: a handler only as inline handlers above, srcdoc cleaned, links safe
    var attrOk = function (el, name, value) {
      var n = String(name).toLowerCase();
      if (/^on/.test(n)) return handlerOk(win, value, n) ? value : null;
      if (n === "srcdoc") return markup(value);
      if (/(?:^|:)href$/.test(n)) return linkOk(value) ? value : null;
      if (/^(?:action|formaction|src|data)$/.test(n) && badScheme(value)) return null;
      return value;
    };
    // the same check however the attribute is set: an Attr node (setAttributeNode, attr.value, nodeValue, textContent)
    // or the link's own property (a.href = …, Object.assign(a, {href}))
    var attrValue = gopd(win.Attr.prototype, "value"), nodeValue = gopd(N, "nodeValue"), textContent = gopd(N, "textContent");
    var attrSafe = function (attr, v) { return attrOk(attr.ownerElement, attr.name, v); };
    if (attrValue && attrValue.set) lock(win.Attr.prototype, "value", { get: attrValue.get, set: function (v) {
      var ok = attrSafe(this, v);
      if (ok !== null) attrValue.set.call(this, ok);
    } });
    [["nodeValue", nodeValue], ["textContent", textContent]].forEach(function (pair) {
      var d = pair[1];
      if (!d || !d.set) return;
      lock(N, pair[0], { get: d.get, set: function (v) {
        if (this.nodeType === 2) { var ok = attrSafe(this, v); if (ok === null) return; v = ok; }
        d.set.call(this, v);
      } });
    });
    ["setAttributeNode", "setAttributeNodeNS"].forEach(function (name) {
      var orig = E[name];
      if (typeof orig !== "function") return;
      lock(E, name, { writable: false, value: function (attr) {
        if (attr && attr.name && attrOk(this, attr.name, attr.value) === null) return null;
        if (attr && /^srcdoc$/i.test(attr.name)) attrValue.set.call(attr, markup(attr.value));
        return orig.apply(this, arguments);
      } });
    });
    [win.HTMLAnchorElement, win.HTMLAreaElement].forEach(function (C) {
      var d = C && gopd(C.prototype, "href");
      if (d && d.set) lock(C.prototype, "href", { get: d.get, set: function (v) { if (linkOk(v)) d.set.call(this, v); } });
    });
    var svgHref = win.SVGAnimatedString && gopd(win.SVGAnimatedString.prototype, "baseVal");
    if (svgHref && svgHref.set) lock(win.SVGAnimatedString.prototype, "baseVal", { get: svgHref.get, set: function (v) {
      if (!badScheme(v)) svgHref.set.call(this, v);
    } });
    var iframeSrc = win.HTMLIFrameElement && gopd(win.HTMLIFrameElement.prototype, "src");
    if (iframeSrc && iframeSrc.set) lock(win.HTMLIFrameElement.prototype, "src", { get: iframeSrc.get, set: function (v) {
      if (!badScheme(v)) iframeSrc.set.call(this, v);
    } });
    lock(E, "setAttribute", { writable: false, value: function (name, value) {
      var v = attrOk(this, name, value);
      if (v === null) return;
      return setAttr.call(this, name, v);
    } });
    lock(E, "setAttributeNS", { writable: false, value: function (ns, name, value) {
      var v = attrOk(this, name, value);
      if (v === null) return;
      return setAttrNS.call(this, ns, name, v);
    } });
    // a same-origin frame is a new window with the browser's own setters: guarded before anyone can reach it
    if (frameWin) lock(win.HTMLIFrameElement.prototype, "contentWindow", { get: function () {
      var w = frameWin.get.call(this);
      install(w);
      return w;
    } });
    if (frameDoc) lock(win.HTMLIFrameElement.prototype, "contentDocument", { get: function () {
      var w = frameWin.get.call(this);
      install(w);
      return frameDoc.get.call(this);
    } });
    ["appendChild", "insertBefore", "replaceChild"].forEach(function (name) {
      var orig = N[name];
      lock(N, name, { writable: false, value: function (node) {
        var out = orig.apply(this, arguments);
        if (node && (node.nodeType === 1 || node.nodeType === 11)) guardFrames(node.nodeType === 11 ? this : node);
        return out;
      } });
    });
    ["append", "prepend", "after", "before", "replaceWith", "insertAdjacentElement", "replaceChildren"].forEach(function (name) {
      var orig = E[name];
      if (typeof orig !== "function") return;
      lock(E, name, { writable: false, value: function () {
        var out = orig.apply(this, arguments);
        guardFrames(this.parentNode || this);
        return out;
      } });
    });
    if (win.Range) ["insertNode", "surroundContents"].forEach(function (name) {
      var orig = win.Range.prototype[name];
      if (typeof orig !== "function") return;
      lock(win.Range.prototype, name, { writable: false, value: function (node) {
        var out = orig.apply(this, arguments);
        guardFrames(node);
        return out;
      } });
    });
    // a frame that loads a new document (srcdoc after load: a new window in WebKit) is guarded again
    try { win.document.addEventListener("load", function (e) { if (e.target && e.target.localName === "iframe") guardFrames(e.target); }, true); } catch (e) {}
    // a new window: none (the apps show no other window); a frame the page wrote in its own HTML, once it is there
    lock(win, "open", { writable: false, value: function () { return null; } });
    try { new win.MutationObserver(function (records) { records.forEach(function (r) {
      [].forEach.call(r.addedNodes, function (n) { guardFrames(n); confine(n); });
    }); }).observe(win.document, { childList: true, subtree: true }); } catch (e) {}
    lock(win, "__bipGuard", { writable: false, value: true });
  }
  install(W);
})();
