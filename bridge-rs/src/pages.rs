//! Pages the agents make for the person: a dashboard on their blood tests, a tracker, a chart, a quiz, a small tool —
//! any subject, one prompt. The agent writes one HTML file (its CSS, script and data inline); the bridge keeps it in its
//! own folder and serves it to the app like any `MEDIA:` file under `/bipagents/pages`. An agent can be talked into
//! writing anything (a web page or a mail it read), so the page is locked before it is kept: a Content-Security-Policy
//! first in its head (no network, no forms, no frames: it runs offline; only two doors the apps answer themselves: the
//! maps' `bipmap:` with fixed map files, and the page's own store's `bipstore:`, page_store.rs), Chart.js from the bridge
//! put inline instead of a CDN's, and the apps show it in a view with no way out (nothing loaded from the network, no
//! navigation, no bridge to the app). The agent's own source is kept beside it (`<id>.source`, never served) for
//! `read_page`; what people type in it, in its store (`<id>.store.json`, never served as a file).

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};

use crate::config::Config;
use crate::tools_knowledge::{self as tk, html::escape};
use crate::{py, Dict};

/// How the app asks for them (`GET /v1/media?path=…`).
pub const PREFIX: &str = "/bipagents/pages";
/// The agent's HTML; Chart.js adds 200 KB when the page uses it.
pub const MAX_BYTES: usize = 1_000_000;
/// Per agent.
pub const MAX_PAGES: usize = 100;
/// A page goes by itself this long after it last changed, unless it stays (`stays`; Alex 28/11: « 7 jours sans
/// signet »). The pages made before 1.2 count from their own last change (Alex: « on s'en fiche »).
pub const KEEP_DAYS: f64 = 7.0;
/// How often the pages are looked at.
pub const EXPIRE_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);
/// One door for the interactive maps (map_tiles.rs, 2026-10-23): `bipmap:` (the iPhone's web view serves it) and
/// `https://bipmap.invalid` (Android's web view answers it before any network: `.invalid` never resolves anywhere
/// else), for the map library the apps ship and the files the bridge keeps for it; MapLibre's worker is a blob. Outside
/// the apps neither answers and the page keeps the map's picture. No WebRTC (security audit of 11/11, IO-1 / AN-2): a
/// peer connection to a STUN/TURN server is no fetch, `connect-src` doesn't cover it; `webrtc 'block'` stops it in
/// Chromium (Android's web view), WebKit ignores it (the iPhone takes the constructors away itself).
/// And one door for the page's own store (page_store.rs, 15/11), in `connect-src` only: `bipstore:` (the iPhone) and
/// `https://bipstore.invalid` (Android), answered by the app with the page it shows, never by the page's choice.
pub const POLICY: &str =
    "default-src 'none'; script-src 'unsafe-inline' bipmap: https://bipmap.invalid; style-src 'unsafe-inline'; \
img-src data: blob:; font-src data:; media-src data: blob:; connect-src bipmap: https://bipmap.invalid bipstore: \
https://bipstore.invalid; form-action 'none'; base-uri 'none'; frame-src 'none'; worker-src blob:; child-src blob:; \
object-src 'none'; webrtc 'block'";
/// No DNS look-up ahead of time for the names a page mentions (`<link rel=dns-prefetch>`, links): a name can carry data
/// and no CSP directive covers it. Sent as a header with the pages served over HTTP, and as a `<meta>` in the page
/// (the apps load it from a string, without headers).
pub const DNS_PREFETCH: (&str, &str) = ("x-dns-prefetch-control", "off");

/// What goes first in every page's head.
pub static HEAD: LazyLock<String> = LazyLock::new(|| {
    format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"{POLICY}\"><meta http-equiv=\"x-dns-prefetch-control\" \
content=\"off\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"color-scheme\" content=\"light dark\">"
    )
});
/// A page id (Python's `re.match` with `$`: a final newline passes too).
pub static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,59}\n?$").expect("valid regex"));
static DOCTYPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(<!doctype[^>]*>)?").expect("valid regex"));
static CHART: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)<script\b[^>]*\bsrc\s*=\s*["']?[^"'\s>]*chart(?:\.umd)?(?:\.min)?\.js[^"'\s>]*["']?[^>]*>\s*</script\s*>"#)
        .expect("valid regex")
});
static OUTSIDE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)<(script|link|img|iframe|audio|video|source)\b[^>]*\b(?:src|href)\s*=\s*["']?((?:https?:)?//[^"'\s>]+)"#,
    )
    .expect("valid regex")
});
static TITLE_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<title\b[^>]*>\s*[^<\s]").expect("valid regex"));
static DOCUMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<(html|head|body)\b").expect("valid regex"));

/// Python's `ValueError` here: a message for the agent.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct ValueError(pub String);

/// Chart.js, inlined in the pages that use it (`static/vendor/chart.umd.min.js`, embedded).
pub fn chart_js() -> &'static [u8] {
    crate::assets::file(&crate::assets::STATIC, "vendor/chart.umd.min.js").unwrap_or(b"")
}

/// The page kit (`static/pagekit/`, embedded): the app's look (light and dark, the agent's colour, cards, big numbers,
/// chips, tables that sort, progress bars, timelines, diagrams, sliders and switches) and its small script (`Bip.bars`,
/// `Bip.line`, `Bip.donut`, `Bip.spark`, `Bip.diagram`, `Bip.whatIf`, the app's colours for Chart.js), so that even a
/// small model makes a polished page with little HTML. Put inline in every page: it still opens offline, alone, years
/// later (the Carnet's Documents, an Obsidian export). All its CSS is in `:where()`: the agent's own CSS wins.
pub fn kit_css() -> &'static str {
    crate::assets::text(&crate::assets::STATIC, "pagekit/kit.css").unwrap_or("")
}

pub fn kit_js() -> &'static str {
    crate::assets::text(&crate::assets::STATIC, "pagekit/kit.js").unwrap_or("")
}

/// What makes the HTML a page inserts while it runs safe (innerHTML, insertAdjacentHTML, document.write…: Alex 03/12,
/// pages are free and innerHTML is allowed): pagekit/guard.js, last in the kit's script.
pub fn guard_js() -> &'static str {
    crate::assets::text(&crate::assets::STATIC, "pagekit/guard.js").unwrap_or("")
}

/// The kit's store (`Bip.store`, window.localStorage, the fields kept by themselves: page_store.rs), put inline after
/// the kit in a page that may keep something, as Chart.js: without its comment lines and indentation (a third of it).
pub fn store_js() -> &'static str {
    static COMPACT: LazyLock<String> = LazyLock::new(|| {
        let source = crate::assets::text(&crate::assets::STATIC, "pagekit/store.js").unwrap_or("");
        source
            .lines()
            .map(str::trim_start)
            .filter(|l| !l.is_empty() && !l.starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    });
    COMPACT.as_str()
}

/// A page that may keep something (1.2, 29/11: what a page keeps is kept by default): one that uses the kit at all
/// (`Bip.store`, `const {store} = Bip`, `Bip?.store`, an alias of `window.Bip`: review of 15/11), the browser's
/// storage (the kit's store stands for it) or has fields (kept by themselves). Its store's kit starts nothing until
/// something is read, written or typed.
static USES_STORE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bBip\b|\b(?:local|session)Storage\b|<(?:input|textarea|select)\b|\bcontenteditable\b")
        .expect("valid regex")
});

pub fn uses_store(source: &str) -> bool {
    USES_STORE.is_match(source)
}

/// A page that keeps what people type (its store) and builds HTML from strings: what a friend types there would run
/// as a script in everyone's page, writing under their names (second review of 15/11). Refused whatever the model:
/// such a page draws typed text as text (Bip.rows, Bip.set, textContent, createElement).
/// (Since 1.2, 29/11, a page's localStorage is its store too: kept, and seen by everyone who sees the page.)
static REMEMBERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\bBip\s*(?:\?\.|\.|\[\s*["'`])\s*store\b|\.\s*store\s*(?:\?\.|\.)\s*(?:get|set|del|list|keys|add|items|edit|drop|onChange|ready)\b|\{\s*store\b[^}]*\}\s*=\s*(?:window\s*\.\s*)?Bip\b|\blocalStorage\b"#)
        .expect("valid regex")
});
/// Free-text editable elements persisted by store.js (`bip.f.*`): `<textarea>`, `contenteditable`, or any `<input>`
/// whose `type` attribute is not strictly an exact ASCII case-insensitive `range`, `checkbox`, or `radio` (no
/// whitespace trimming: browsers treat `<input type=" range ">` as `type="text"`).
static EDITABLE_FIELD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<textarea\b|\bcontenteditable\b").expect("valid regex"));

fn is_html_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn starts_with_tag_boundary(bytes: &[u8], i: usize, pat: &[u8]) -> bool {
    i + pat.len() <= bytes.len()
        && bytes[i..i + pat.len()].eq_ignore_ascii_case(pat)
        && (i + pat.len() == bytes.len()
            || is_html_space(bytes[i + pat.len()])
            || matches!(bytes[i + pat.len()], b'/' | b'>'))
}

fn contains_input_tag(slice: &[u8]) -> bool {
    (0..slice.len()).any(|i| slice[i] == b'<' && starts_with_tag_boundary(slice, i, b"<input"))
}

/// Fail-closed fallback used when a document enters foreign or special HTML5 contexts (`<svg>`, `<math>`, `<select>`,
/// `<colgroup>`, `<frameset>`, `<plaintext>`, `<template>`, or a self-closing script/rawtext tag): checks every raw
/// `<input` tag occurrence (stepping by 1 byte so a quoted attribute cannot hide a real `<input`).
fn any_raw_input_unsafe(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' && starts_with_tag_boundary(bytes, i, b"<input") {
            let mut j = i + 6;
            let (closed, input_unsafe, _) = parse_tag_attrs(bytes, &mut j, true);
            if !closed || input_unsafe {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Parses HTML tag attributes from `bytes[*i..]` until `>` or EOF following the HTML5 attribute tokenizer states.
/// Returns `(closed, input_unsafe, self_closing)`.
fn parse_tag_attrs(bytes: &[u8], i: &mut usize, is_input: bool) -> (bool, bool, bool) {
    let len = bytes.len();
    let mut saw_type = false;
    let mut bad_type = false;
    let mut closed = false;
    let mut self_closing = false;

    while *i < len {
        while *i < len && is_html_space(bytes[*i]) {
            *i += 1;
        }
        if *i >= len {
            break;
        }
        if bytes[*i] == b'/' {
            *i += 1;
            if *i < len && bytes[*i] == b'>' {
                self_closing = true;
                closed = true;
                *i += 1;
                break;
            }
            continue;
        }
        if bytes[*i] == b'>' {
            closed = true;
            *i += 1;
            break;
        }
        // HTML5 before-attribute-name: a leading '=' begins an attribute name starting with '='.
        let name_start = *i;
        *i += 1;
        while *i < len && !is_html_space(bytes[*i]) && !matches!(bytes[*i], b'=' | b'/' | b'>') {
            *i += 1;
        }
        let name = &bytes[name_start..*i];
        while *i < len && is_html_space(bytes[*i]) {
            *i += 1;
        }
        let mut val: Option<&[u8]> = None;
        if *i < len && bytes[*i] == b'=' {
            *i += 1;
            while *i < len && is_html_space(bytes[*i]) {
                *i += 1;
            }
            if *i < len && (bytes[*i] == b'"' || bytes[*i] == b'\'') {
                let q = bytes[*i];
                *i += 1;
                let vs = *i;
                while *i < len && bytes[*i] != q {
                    *i += 1;
                }
                if *i >= len {
                    return (false, true, false);
                }
                val = Some(&bytes[vs..*i]);
                *i += 1;
            } else if *i < len && bytes[*i] != b'>' {
                let vs = *i;
                while *i < len && !is_html_space(bytes[*i]) && bytes[*i] != b'>' {
                    *i += 1;
                }
                val = Some(&bytes[vs..*i]);
            } else {
                val = Some(b"");
            }
        }
        if is_input && name.eq_ignore_ascii_case(b"type") {
            let safe_type = val.is_some_and(|v| {
                v.eq_ignore_ascii_case(b"range")
                    || v.eq_ignore_ascii_case(b"checkbox")
                    || v.eq_ignore_ascii_case(b"radio")
            });
            if !safe_type {
                bad_type = true;
            }
            saw_type = true;
        }
    }
    let input_unsafe = is_input && (!closed || !saw_type || bad_type);
    (closed, input_unsafe, self_closing)
}

/// Advances `i` past a `<script>` body and its closing tag, tracking HTML5 escaped and double-escaped states.
fn skip_script_body(bytes: &[u8], i: &mut usize) {
    #[derive(Clone, Copy)]
    enum ScriptState {
        Data,
        Escaped,
        DoubleEscaped,
    }
    let len = bytes.len();
    let mut state = ScriptState::Data;
    while *i < len {
        match state {
            ScriptState::Data => {
                if bytes[*i..].starts_with(b"<!-->") {
                    *i += 5;
                    continue;
                }
                if bytes[*i..].starts_with(b"<!--->") {
                    *i += 6;
                    continue;
                }
                if bytes[*i..].starts_with(b"<!--") {
                    *i += 4;
                    state = ScriptState::Escaped;
                    continue;
                }
                if starts_with_tag_boundary(bytes, *i, b"</script") {
                    *i += 8;
                    let _ = parse_tag_attrs(bytes, i, false);
                    return;
                }
            }
            ScriptState::Escaped => {
                if bytes[*i..].starts_with(b"-->") {
                    *i += 3;
                    state = ScriptState::Data;
                    continue;
                }
                if starts_with_tag_boundary(bytes, *i, b"<script") {
                    *i += 7;
                    state = ScriptState::DoubleEscaped;
                    continue;
                }
                if starts_with_tag_boundary(bytes, *i, b"</script") {
                    *i += 8;
                    let _ = parse_tag_attrs(bytes, i, false);
                    return;
                }
            }
            ScriptState::DoubleEscaped => {
                if bytes[*i..].starts_with(b"-->") {
                    *i += 3;
                    state = ScriptState::Data;
                    continue;
                }
                if starts_with_tag_boundary(bytes, *i, b"</script") {
                    *i += 8;
                    state = ScriptState::Escaped;
                    continue;
                }
            }
        }
        *i += 1;
    }
}

/// Advances `i` past a RAWTEXT/RCDATA body until its matching `</tag>` end tag (or EOF).
fn skip_rawtext_body(bytes: &[u8], i: &mut usize, tag: &[u8]) {
    let len = bytes.len();
    while *i < len {
        if bytes[*i] == b'<'
            && *i + 2 + tag.len() <= len
            && bytes[*i + 1] == b'/'
            && bytes[*i + 2..*i + 2 + tag.len()].eq_ignore_ascii_case(tag)
        {
            let after = *i + 2 + tag.len();
            if after == len || is_html_space(bytes[after]) || matches!(bytes[after], b'/' | b'>') {
                *i = after;
                let _ = parse_tag_attrs(bytes, i, false);
                return;
            }
        }
        *i += 1;
    }
}

fn remembers_fields(source: &str) -> bool {
    if EDITABLE_FIELD.is_match(source) {
        return true;
    }
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // HTML5 comment (`<!-- ... -->`, including abrupt `<!-->` / `<!--->` and `--!>`).
        if bytes[i..].starts_with(b"<!--") {
            i += 4;
            if i < len && bytes[i] == b'>' {
                i += 1;
                continue;
            }
            if bytes[i..].starts_with(b"->") {
                i += 2;
                continue;
            }
            while i < len {
                if bytes[i..].starts_with(b"-->") {
                    i += 3;
                    break;
                }
                if bytes[i..].starts_with(b"--!>") {
                    i += 4;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Fail closed on CDATA sections (foreign-content tokenizer rules).
        if i + 9 <= len && bytes[i..i + 9].eq_ignore_ascii_case(b"<![cdata[") {
            return true;
        }
        // Bogus comments, DOCTYPE, processing instructions: ended by the first '>'.
        if i + 1 < len && matches!(bytes[i + 1], b'!' | b'?') {
            i += 2;
            while i < len && bytes[i] != b'>' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            continue;
        }
        // End tag `</name ...>` or bogus end comment `</...>`
        if i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            if i < len && bytes[i] == b'>' {
                i += 1;
                continue;
            }
            if i < len && bytes[i].is_ascii_alphabetic() {
                while i < len && !is_html_space(bytes[i]) && !matches!(bytes[i], b'/' | b'>') {
                    i += 1;
                }
                let (closed, _, _) = parse_tag_attrs(bytes, &mut i, false);
                if !closed {
                    return true;
                }
            } else {
                while i < len && bytes[i] != b'>' {
                    i += 1;
                }
                if i < len {
                    i += 1;
                }
            }
            continue;
        }
        // Start tag `<name ...>`
        if i + 1 < len && bytes[i + 1].is_ascii_alphabetic() {
            let name_start = i + 1;
            i += 2;
            while i < len && !is_html_space(bytes[i]) && !matches!(bytes[i], b'/' | b'>') {
                i += 1;
            }
            let tag = &bytes[name_start..i];
            let is_input = tag.eq_ignore_ascii_case(b"input");
            let (closed, input_unsafe, self_closing) = parse_tag_attrs(bytes, &mut i, is_input);
            if !closed || input_unsafe {
                return true;
            }
            if tag.eq_ignore_ascii_case(b"svg")
                || tag.eq_ignore_ascii_case(b"math")
                || tag.eq_ignore_ascii_case(b"select")
                || tag.eq_ignore_ascii_case(b"colgroup")
                || tag.eq_ignore_ascii_case(b"frameset")
                || tag.eq_ignore_ascii_case(b"plaintext")
                || tag.eq_ignore_ascii_case(b"template")
            {
                return any_raw_input_unsafe(bytes);
            }
            if tag.eq_ignore_ascii_case(b"script") {
                if self_closing {
                    return any_raw_input_unsafe(bytes);
                }
                skip_script_body(bytes, &mut i);
            } else if tag.eq_ignore_ascii_case(b"style")
                || tag.eq_ignore_ascii_case(b"title")
                || tag.eq_ignore_ascii_case(b"xmp")
                || tag.eq_ignore_ascii_case(b"iframe")
                || tag.eq_ignore_ascii_case(b"noembed")
                || tag.eq_ignore_ascii_case(b"noframes")
                || tag.eq_ignore_ascii_case(b"noscript")
            {
                if self_closing {
                    return any_raw_input_unsafe(bytes);
                }
                let body_start = i;
                skip_rawtext_body(bytes, &mut i, tag);
                if contains_input_tag(&bytes[body_start..i]) {
                    return true;
                }
            }
            continue;
        }
        i += 1;
    }
    false
}
/// A page that remembers making a link, or a place to go, from a string (re-check of 15/11, R3-2): a friend's
/// « javascript:… » typed in it would run when someone taps it (the policy allows inline scripts; Android's web view
/// never asks the app about a javascript: link). The `document.write` above is any object's (`var doc = document`).
static LINK_SINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\.\s*(?:href|action|formaction)\s*\+?=[^=]|\[\s*['\x22`](?:href|action|formaction)['\x22`]\s*\]\s*\+?=[^=]|\bsetAttribute(?:NS)?\s*\([^)]*?['\x22`](?:xlink:)?(?:href|action|formaction)['\x22`]|\blocation\s*=[^=]|\blocation\s*\.\s*(?:assign|replace)\s*\(")
        .expect("valid regex")
});

pub const TYPED_AS_LINK: &str = "No page: it keeps what people type (localStorage, Bip.store) and makes links or goes to addresses \
from strings (a.href =, setAttribute('href', …), location =…): a friend's « javascript:… » would run when someone taps \
it. Put such a link in with innerHTML instead (el.innerHTML = '<a href=\"' + url + '\">…</a>': the page's guard keeps \
https:, mailto:, tel: and # links and drops the others), or show the address as text; then call create_page again.";

/// Why a page that remembers is refused for making a link, or a place to go, from strings (None: it may be kept).
/// HTML built from strings is no reason any more (Alex 03/12: pages are free): the kit's guard.js cleans every piece
/// of HTML a page inserts while it runs; a link set as a property (`a.href = …`, `location = …`) is out of its reach.
pub fn draws_typed_link(source: &str) -> Option<&'static str> {
    if !USES_STORE.is_match(source) || !(REMEMBERS.is_match(source) || remembers_fields(source)) {
        return None;
    }
    LINK_SINK.is_match(source).then_some(TYPED_AS_LINK)
}

/// The kit as it goes in a page's head, in the colours of the agent's kind (`daily`, `wellness`…; else the app's). With
/// its store when `store` (a page that uses `Bip.store`), the 3D exercises when `exo` (exercises.rs).
pub fn kit_with(tint: Option<&str>, store: bool, exo: bool) -> String {
    let tint = tint.filter(|t| crate::souls::CATEGORIES.contains(t)).unwrap_or("");
    // the guard last: it wraps what store.js wraps (its fields' marks still made), then nothing can unwrap it
    let store = if store { store_js() } else { "" };
    let (exo_css, exo) = if exo { (crate::exercises::kit_css(), crate::exercises::kit_js()) } else { ("", String::new()) };
    let script = [kit_js(), store, &exo, guard_js()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
    format!(
        "<style id=\"bip-kit\">{}</style><script id=\"bip-kit-js\">{}</script>",
        (kit_css().to_string() + exo_css).replace("</style", "<\\/style"),
        script.replace("__BIP_TINT__", tint).replace("</script", "<\\/script")
    )
}

/// The page as served: its kit (style, kit.js, store.js, guard.js) the bridge's current one, not the copy made when the
/// page was (review 2 of fix-page-raw-html, 03/12: the page's safety is the kit's guard, a fix must reach every page).
/// Its colours and whether it carries the store kept as they were. A page without our kit: as it is.
pub fn refresh_kit(kept: &str) -> String {
    let after_head = kept.find(HEAD.as_str()).map(|i| i + HEAD.len()).unwrap_or(0);
    let Some(rel) = kept[after_head..].find("<style id=\"bip-kit\">") else { return kept.to_string() };
    let start = after_head + rel;
    let Some(script) = kept[start..].find("<script id=\"bip-kit-js\">").map(|i| start + i) else { return kept.to_string() };
    let Some(end) = kept[script..].find("</script>").map(|i| script + i + "</script>".len()) else { return kept.to_string() };
    let old = &kept[start..end];
    let tint = KIT_TINT.captures(old).map(|c| c[1].to_string());
    let fresh = kit_with(tint.as_deref(), old.contains("window.Bip.store = store"), old.contains(crate::exercises::SEED_ID));
    if fresh == old {
        return kept.to_string();
    }
    format!("{}{fresh}{}", &kept[..start], &kept[end..])
}

static KIT_TINT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"var TINT = "([a-z]{1,20})";"#).expect("valid regex"));

/// The id of the store's snapshot in a page (store.js reads it before the page's scripts run).
pub const SEED_ID: &str = "bip-store-seed";
/// Emitted in `<head>` before `store.js` when a page carries the store without any static free-text field:
/// locks `store.js` field persistence to fixed/numeric controls (`checkbox`, `radio`, `range`, `select`) only.
pub const CONTROLS_META: &str = "<meta name=\"bip-fields\" content=\"controls\">";

/// The page as served (`kept`: its HTML as kept), with its store as it stands (`view`: page_store.rs `view`) put in
/// it before the kit (1.2, 29/11): a read when the page opens answers at once (`localStorage.getItem`, Bip.store.get).
/// JSON in a `<script type="application/json">` (never run), every `<`, `>` and `&` as `\u…`: what people typed can't
/// close it. A page without the kit (made before it, or not one of ours) is served as it is.
pub fn seeded(kept: &str, view: &Value) -> String {
    let refreshed = refresh_kit(kept);
    let kept = refreshed.as_str();
    let after_head = kept.find(HEAD.as_str()).map(|i| i + HEAD.len()).unwrap_or(0);
    let Some(rel) = kept[after_head..].find("<style id=\"bip-kit\">") else { return kept.to_string() };
    let at = after_head + rel;
    if !kept[at..].contains("window.Bip.store = store") {
        return kept.to_string();
    }
    let json = serde_json::to_string(view)
        .unwrap_or_else(|_| "{}".into())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    format!("{}<script type=\"application/json\" id=\"{SEED_ID}\">{json}</script>{}", &kept[..at], &kept[at..])
}

pub fn root(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("agent-pages")
}

pub fn slug(title: &str) -> String {
    let text = tk::dashes(&tk::ascii_fold(&tk::spaced_punctuation(title)).to_lowercase());
    let text = tk::head(text.trim_matches('-'), 40).trim_matches('-').to_string();
    if text.is_empty() {
        "page".into()
    } else {
        text
    }
}

pub fn media_path(agent: &str, page: &str) -> String {
    format!("{PREFIX}/{agent}/{page}.html")
}

/// The page as kept: the policy first in its head (before anything that could run), a whole document even when the
/// agent wrote a fragment, the kit then Chart.js inline. With what it asks from the network (it will not load: the
/// agent hears). In the colours of the agent's kind.
pub fn lock_with(source: &str, title: &str, tint: Option<&str>) -> (String, Vec<String>) {
    let without_chart = CHART.replace_all(source, "");
    let mut outside: Vec<String> = OUTSIDE.captures_iter(&without_chart).map(|c| c[2].to_string()).collect();
    outside.sort();
    outside.dedup();
    let mut body = source.to_string();
    if CHART.is_match(&body) {
        let library =
            tk::universal_newlines(String::from_utf8_lossy(chart_js()).into_owned()).replace("</script", "<\\/script");
        // the app's colours for the charts, before the page's own script draws them
        let inline = format!("<script>{library}\n;window.Bip&&Bip._chart&&Bip._chart();</script>");
        body = CHART.replacen(&body, 1, regex::NoExpand(&inline)).into_owned();
        body = CHART.replace_all(&body, "").into_owned();
    }
    // its title in the page, as written (the apps read it there: a page without one showed its id's words, « L
    // enquete » for « L'enquête »)
    let named = if TITLE_TAG.is_match(&body) || title.trim().is_empty() {
        String::new()
    } else {
        format!("<title>{}</title>", escape(title))
    };
    if !DOCUMENT.is_match(&body) {
        body = format!("<body>{body}</body>");
    }
    let found = DOCTYPE.captures(&body).expect("always matches");
    let doctype = found.get(1).map(|m| m.as_str().to_string()).unwrap_or_else(|| "<!doctype html>".into());
    let rest = &body[found.get(0).map(|m| m.end()).unwrap_or(0)..];
    let has_store = uses_store(source);
    let controls = if has_store && !remembers_fields(source) { CONTROLS_META } else { "" };
    // A <meta> before <html> opens the head: the policy is in force before the agent's first tag.
    (format!("{doctype}\n{}{controls}{}{named}\n{rest}", *HEAD, kit_with(tint, has_store, source.contains("data-exo"))), outside)
}

static MAP_SRC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\bsrc\s*=\s*(["'])map:([A-Za-z0-9-]{1,40})(["'])"#).expect("valid regex"));

/// The agent's maps (`src="map:<id>"`, maps.rs) put inline as data: URIs: the page still opens offline, alone.
pub fn inline_maps(config: &Config, agent: &str, html: &str) -> String {
    use base64::Engine;
    MAP_SRC
        .replace_all(html, |c: &regex::Captures| match crate::maps::file(config, agent, &c[2]) {
            Some(path) => match std::fs::read(path) {
                Ok(data) => {
                    format!(
                        "src={}data:image/png;base64,{}{}",
                        &c[1],
                        base64::engine::general_purpose::STANDARD.encode(data),
                        &c[3]
                    )
                }
                Err(_) => c[0].to_string(),
            },
            None => c[0].to_string(),
        })
        .into_owned()
}

static MAP_CARD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<figure\b[^>]*\bclass\s*=\s*["'][^"']*\bmap-card\b[^"']*["'][^>]*>.*?</figure\s*>"#)
        .expect("valid regex")
});
static MAP_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:\bsrc\s*=\s*["']map:|\bdata-map\s*=\s*["'])([A-Za-z0-9-]{1,40})["']"#).expect("valid regex")
});
/// A map drawn by the page itself: its places would be the model's guesses (2026-10-31, Lisbon's monuments in the sea).
static OWN_MAP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bmaplibregl\b|leaflet(?:\.js|\.css|@|/dist)|\bL\.(?:map|marker|tileLayer)\s*\(|bipmap:")
        .expect("valid regex")
});

pub const OWN_MAP_REFUSED: &str = "No page: it draws a map of its own (or a map card map_image did not make), with \
places guessed. Call map_image with the places' names or addresses (and area: the town), then put the card it gives \
in the page as it is.";

/// The maps of a page as `map_image` made them: each map card (`<figure class="map-card">` with `map:<id>`) rebuilt
/// from the map's kept data, whatever the agent wrote in it (positions come from the geocoder only); a card of an
/// older map without data stays as written. Err: a map the page draws itself, or a card of no known map.
pub fn expand_maps(config: &Config, agent: &str, html: &str) -> Result<String, ValueError> {
    let outside_cards = MAP_CARD.replace_all(html, "");
    if OWN_MAP.is_match(&outside_cards) {
        return Err(ValueError(OWN_MAP_REFUSED.into()));
    }
    let mut refused = false;
    let expanded = MAP_CARD.replace_all(html, |c: &regex::Captures| {
        let card = &c[0];
        let id = MAP_ID.captures(card).map(|m| m[1].to_string()).unwrap_or_default();
        match crate::maps::kept(config, agent, &id) {
            Some(map) => crate::maps::figure_of(&map),
            None if !id.is_empty() && crate::maps::file(config, agent, &id).is_some() && !OWN_MAP.is_match(card) => {
                card.to_string()
            }
            None => {
                refused = true;
                card.to_string()
            }
        }
    });
    if refused {
        return Err(ValueError(OWN_MAP_REFUSED.into()));
    }
    Ok(expanded.into_owned())
}

fn meta_path(folder: &Path, page: &str) -> PathBuf {
    folder.join(format!("{page}.json"))
}

fn read_meta(path: &Path) -> Dict {
    match tk::read_text(path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
        Some(Value::Object(map)) => map,
        _ => Dict::new(),
    }
}

/// `page.strip().lower().removesuffix(".html")`.
fn normalize(page: &str) -> String {
    let page = tk::strip(page).to_lowercase();
    page.strip_suffix(".html").map(str::to_string).unwrap_or(page)
}

fn unknown(page: &str) -> anyhow::Error {
    ValueError(format!("unknown page id: {page} (see list_pages)")).into()
}

/// Keeps a new page, or a new version of `page` (same path: the person's link shows the new one).
pub fn save(config: &Config, agent: &str, html: &str, title: &str, page: Option<&str>) -> anyhow::Result<Dict> {
    save_marked(config, agent, html, title, page, None)
}

/// What a page made in a shared conversation carries (shared_pages.rs): `group`, seen only by that conversation's
/// people (`GROUP_META` in its head: the apps offer no « Partager » for it); `asked_by`, made at a relative's request
/// (a line at its top says so, in the agent's language `lang`). Both kept across its versions.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mark {
    pub group: bool,
    pub asked_by: Option<String>,
    pub lang: String,
}

/// The mark of a page seen only by a shared conversation's people (the apps read it in the HTML).
pub const GROUP_META: &str = "<meta name=\"bipagents-group\" content=\"1\">";
/// The class of the line saying whose request the page was made at.
pub const ASKED_CLASS: &str = "bip-asked";

static BODY_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<body\b[^>]*>").expect("valid regex"));

static HTML_LANG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)<html\b[^>]*?\slang\s*=\s*["']?([A-Za-z]{2,3})(?:[-_][A-Za-z0-9]+)*["']?"#).expect("valid regex"));

/// The language a page says it is in (`<html lang>`), when it is one the app speaks.
pub fn page_language(html: &str) -> Option<String> {
    let code = HTML_LANG.captures(html)?.get(1)?.as_str().to_lowercase();
    ["fr", "en", "de", "es", "nl"].contains(&code.as_str()).then_some(code)
}

static NOT_TEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<(script|style)\b.*?</(script|style)\s*>|<[^>]*>").expect("valid regex"));

/// The language a page's own words are clearly in (memory_language.rs `detect`: its scripts and styles left out),
/// for a page that doesn't say it in `<html lang>`.
pub fn text_language(html: &str) -> Option<String> {
    let text = NOT_TEXT.replace_all(html, " ");
    crate::memory_language::detect(&text).map(str::to_string)
}

/// « Faite à la demande de Marie » in the agent's language.
pub fn asked_line(name: &str, lang: &str) -> String {
    let name = escape(name);
    match lang.split(['-', '_']).next().unwrap_or("") {
        "fr" => format!("Faite à la demande de {name}"),
        "de" => format!("Auf Wunsch von {name} erstellt"),
        "es" => format!("Hecha a petición de {name}"),
        "nl" => format!("Gemaakt op verzoek van {name}"),
        _ => format!("Made at {name}\u{2019}s request"),
    }
}

/// The locked page with its mark: the group's meta right after the policy, the request's line first in its body
/// (styled inline and `!important`, so the page's own CSS doesn't hide it by accident).
pub fn apply_mark(locked: &str, mark: &Mark) -> String {
    let mut out = locked.to_string();
    if mark.group && !out.contains(GROUP_META) {
        out = out.replacen(HEAD.as_str(), &format!("{}{GROUP_META}", *HEAD), 1);
    }
    if let Some(name) = mark.asked_by.as_deref().filter(|n| !n.trim().is_empty()) {
        let line = format!(
            "<div class=\"{ASKED_CLASS}\" role=\"note\" style=\"display:block!important;visibility:visible!important;\
opacity:1!important;position:static!important;margin:10px 12px 0!important;padding:6px 12px!important;\
border-radius:999px!important;background:rgba(127,127,127,.16)!important;color:inherit!important;\
font:600 12.5px/1.35 -apple-system,system-ui,sans-serif!important;width:fit-content!important\">{}</div>",
            asked_line(name, &mark.lang)
        );
        out = match BODY_TAG.find(&out) {
            Some(tag) => format!("{}{line}{}", &out[..tag.end()], &out[tag.end()..]),
            None => format!("{out}{line}"),
        };
    }
    out
}

/// [`save`], with the mark of a page made in a shared conversation (None: the page keeps the one it had).
pub fn save_marked(
    config: &Config,
    agent: &str,
    html: &str,
    title: &str,
    page: Option<&str>,
    mark: Option<&Mark>,
) -> anyhow::Result<Dict> {
    save_asked(config, agent, html, title, page, mark, &crate::exercises::asked(html))
}

/// [`save_marked`], its exercises read already (create_page fetches their pictures first).
pub fn save_asked(
    config: &Config,
    agent: &str,
    html: &str,
    title: &str,
    page: Option<&str>,
    mark: Option<&Mark>,
    exercises: &crate::exercises::Asked,
) -> anyhow::Result<Dict> {
    let html = tk::strip(html);
    if html.is_empty() {
        return Err(ValueError("the page is empty: give its whole HTML".into()).into());
    }
    if let Some(refused) = draws_typed_link(html) {
        return Err(ValueError(refused.into()).into());
    }
    let size = html.len();
    if size > MAX_BYTES {
        return Err(ValueError(format!(
            "the page is too big ({} KB, at most {} KB): keep the data to what it shows, no images in base64",
            size / 1000,
            MAX_BYTES / 1000
        ))
        .into());
    }
    let mut title = tk::head(&tk::squeeze(title), 80).to_string();
    let folder = root(config).join(agent);
    let mut page = match page {
        Some(p) => {
            let p = normalize(p);
            if !ID.is_match(&p) {
                return Err(unknown(&p));
            }
            Some(p)
        }
        None => None,
    };
    let known = match &page {
        Some(p) if !p.is_empty() => read_meta(&meta_path(&folder, p)),
        _ => Dict::new(),
    };
    if known.is_empty() {
        if list_pages(config, agent).len() >= MAX_PAGES {
            return Err(ValueError(format!(
                "this agent already has {MAX_PAGES} pages: update one or ask the person which to delete"
            ))
            .into());
        }
        if page.is_none() {
            let base = slug(if title.is_empty() { "page" } else { &title });
            let (mut candidate, mut n) = (base.clone(), 2);
            while meta_path(&folder, &candidate).exists() {
                candidate = format!("{base}-{n}");
                n += 1;
            }
            page = Some(candidate);
        }
    }
    let page = page.unwrap_or_default();
    if title.is_empty() {
        title = tk::str_or_empty(known.get("title"));
    }
    if title.is_empty() {
        title = tk::capitalize(&page.replace('-', " "));
    }
    let tint = config.agent(Some(agent)).and_then(|a| a.category.clone());
    let with_maps = expand_maps(config, agent, html)?;
    let (locked, outside) = lock_with(&with_maps, &title, tint.as_deref());
    let locked = inline_maps(config, agent, &locked);
    let (locked, shown) = crate::exercises::show(config, &locked, exercises);
    let locked = locked.replacen("<style id=\"bip-kit\">", &(crate::exercises::seed(config, exercises, &shown) + "<style id=\"bip-kit\">"), 1);
    // the mark it had stays; a new one adds to it
    let kept = Mark {
        group: known.get("group").map(py::truthy).unwrap_or(false) || mark.is_some_and(|m| m.group),
        asked_by: mark
            .and_then(|m| m.asked_by.clone())
            .or_else(|| Some(tk::str_or_empty(known.get("asked_by"))).filter(|n| !n.is_empty())),
        // the page's own language first (filming 18/11: a family agent made in French, a conversation in English)
        // then its words (a page of only a body), then the conversation's mark: the bridge doesn't know the asking
        // member's own language (the member's bridge doesn't send it)
        lang: page_language(html)
            .or_else(|| text_language(html))
            .or_else(|| mark.map(|m| m.lang.clone()))
            .unwrap_or_else(|| crate::names::agent_language(config, agent)),
    };
    let locked = apply_mark(&locked, &kept);
    std::fs::create_dir_all(&folder)?;
    let now = tk::now_iso_seconds();
    let version = match known.get("version") {
        Some(v) if py::truthy(v) => py::py_int(v).map_err(ValueError)?,
        _ => 0,
    } + 1;
    let created = match known.get("created") {
        Some(v) if py::truthy(v) => v.clone(),
        _ => Value::String(now.clone()),
    };
    let mut meta = Dict::new();
    meta.insert("title".into(), json!(title));
    meta.insert("created".into(), created);
    meta.insert("updated".into(), json!(now));
    meta.insert("version".into(), json!(version));
    meta.insert("bytes".into(), json!(locked.len()));
    // its place in the Carnet and its signet stay across versions (set_link, set_kept)
    for key in ["notebook", "private", "kept", "kept_by"] {
        if let Some(v) = known.get(key) {
            meta.insert(key.into(), v.clone());
        }
    }
    if kept.group {
        meta.insert("group".into(), json!(true));
    }
    if let Some(name) = &kept.asked_by {
        meta.insert("asked_by".into(), json!(name));
    }
    let record = py::dumps(&Value::Object(meta.clone())) + "\n";
    if version > 1 {
        // made again: what people typed in it, kept as it stood (its new script runs in their pages under their
        // names: page_store.rs `snapshot`, a way back)
        crate::page_store::snapshot(config, agent, &page, version - 1);
    }
    for (name, text) in [
        (format!("{page}.source"), html.to_string()),
        (format!("{page}.html"), locked),
        (format!("{page}.json"), record),
    ] {
        tk::replace_with(&folder.join(format!(".{name}.part")), &folder.join(&name), text.as_bytes())?;
    }
    let mut out = Dict::new();
    out.insert("page".into(), json!(page));
    out.insert("path".into(), json!(media_path(agent, &page)));
    out.insert("outside".into(), json!(outside));
    out.extend(meta);
    Ok(out)
}

/// A page's place in the Carnet: linked to a Carnet page (`link`: its stable id and part, « main » or « health »),
/// and kept in the private health part (`private`: made by the agent the person chose for their health, or linked to
/// that part; once private, always). Nothing else of the page changes.
pub fn set_link(
    config: &Config,
    agent: &str,
    page: &str,
    link: Option<(&str, &str)>,
    private: bool,
) -> anyhow::Result<()> {
    let page = normalize(page);
    if !ID.is_match(&page) {
        return Err(unknown(&page));
    }
    let folder = root(config).join(agent);
    let path = meta_path(&folder, &page);
    let mut meta = read_meta(&path);
    if meta.is_empty() {
        return Err(unknown(&page));
    }
    if let Some((id, part)) = link {
        meta.insert("notebook".into(), json!({"id": id, "part": part}));
    }
    if private || link.is_some_and(|(_, part)| part == "health") {
        meta.insert("private".into(), json!(true));
    }
    let record = py::dumps(&Value::Object(meta)) + "\n";
    tk::replace_with(&folder.join(format!(".{page}.json.part")), &path, record.as_bytes())?;
    Ok(())
}

/// Whether a page belongs to the private health part (`private` in its record).
pub fn private(meta: &Dict) -> bool {
    meta.get("private").map(py::truthy).unwrap_or(false)
}

/// The Carnet page a page is linked to: (its id, its part), if any.
pub fn link(meta: &Dict) -> Option<(String, String)> {
    let n = meta.get("notebook")?;
    let id = tk::str_or_empty(n.get("id"));
    (!id.is_empty()).then(|| (id, tk::str_or_empty(n.get("part"))))
}

/// The signet (`by`: « person » from the app, « agent » when its agent keeps it), or none (`None`). Nothing else of
/// the page changes. Err: no such page.
pub fn set_kept(config: &Config, agent: &str, page: &str, by: Option<&str>) -> anyhow::Result<()> {
    let page = normalize(page);
    if !ID.is_match(&page) {
        return Err(unknown(&page));
    }
    let folder = root(config).join(agent);
    let path = meta_path(&folder, &page);
    let mut meta = read_meta(&path);
    if meta.is_empty() {
        return Err(unknown(&page));
    }
    match by {
        Some(by) => {
            let already_person = meta.get("kept").map(py::truthy).unwrap_or(false)
                && meta.get("kept_by").and_then(Value::as_str) == Some("person");
            meta.insert("kept".into(), json!(true));
            if !(by == "agent" && already_person) {
                meta.insert("kept_by".into(), json!(by));
            }
        }
        None => {
            meta.remove("kept");
            meta.remove("kept_by");
        }
    }
    let record = py::dumps(&Value::Object(meta)) + "\n";
    tk::replace_with(&folder.join(format!(".{page}.json.part")), &path, record.as_bytes())?;
    Ok(())
}

/// Why page `page` of `agent` never goes by itself (None: it goes `KEEP_DAYS` after it last changed):
/// - `kept`: a signet (the person's, from the app) or its agent kept it (`create_page` with `keep`);
/// - `notebook`: linked to the Carnet (a page of it, or its private health part);
/// - `shared`: made in a shared conversation (a group), or its agent is one other people talk to (the family's, a
///   project's, one shared with a relative), or a conversation of its agent is shared read-only (read_shares.rs);
/// - `typed`: people typed in its store (page_store.rs; Alex 29/11);
/// - `live`: its agent keeps it up to date, with `page_data` or from a routine that names it.
pub fn stays(config: &Config, agent: &str, page: &str, meta: &Dict) -> Option<&'static str> {
    if meta.get("kept").map(py::truthy).unwrap_or(false) {
        return Some("kept");
    }
    if link(meta).is_some() || private(meta) {
        return Some("notebook");
    }
    if meta.get("group").map(py::truthy).unwrap_or(false)
        || crate::vault::others_facing(config, agent)
        || crate::read_shares::has_live_share(config, agent)
    {
        return Some("shared");
    }
    if crate::page_store::typed_by_people(config, agent, page) {
        return Some("typed");
    }
    let named = |text: &str| text.contains(page) || text.contains(&media_path(agent, page));
    if crate::page_store::written_by_agent(config, agent, page)
        || crate::routines::load(config).routines.iter().any(|r| r.agent == agent && named(&r.prompt))
        || crate::triggers::load(config).triggers.iter().any(|t| t.agent == agent && named(&t.prompt))
    {
        return Some("live");
    }
    None
}

/// When page `page` goes by itself (Unix time), None while it stays (`stays`).
pub fn expires_at(config: &Config, agent: &str, page: &str, meta: &Dict) -> Option<f64> {
    if stays(config, agent, page, meta).is_some() {
        return None;
    }
    timestamp(&py::py_str(meta.get("updated").unwrap_or(&Value::Null))).map(|t| t + KEEP_DAYS * 86400.0)
}

/// The pages past their time, deleted (with their store): (agent, page) of each.
pub fn expire(config: &Config, now: f64) -> Vec<(String, String)> {
    let mut gone = Vec::new();
    for agent in config.agents.keys() {
        for item in list_pages(config, agent) {
            let page = tk::str_or_empty(item.get("page"));
            if expires_at(config, agent, &page, &item).is_some_and(|at| at <= now) && delete(config, agent, &page) {
                tracing::info!(agent = %agent, page = %page, "agent page gone by itself (7 days, no signet)");
                gone.push((agent.clone(), page));
            }
        }
    }
    gone
}

/// Every `EXPIRE_EVERY`, the pages past their time go (app.rs `start_background`).
pub async fn expire_forever(state: crate::app::AppState) {
    loop {
        let config = state.config();
        let _ = tokio::task::spawn_blocking(move || expire(&config, py::time_time())).await;
        tokio::time::sleep(EXPIRE_EVERY).await;
    }
}

/// A `MEDIA:` path that names a page of this bridge (`/bipagents/pages/<agent>/<page>.html`) not kept here: a name
/// the model made up (9/11, routine reports on 63a8dec4 and after: `placeholder.html`, `x.html`… opened on a 404)
/// or a page deleted since. False for any other path (not the bridge's to say).
pub fn missing(config: &Config, path: &str) -> bool {
    let Some(rest) = path.strip_prefix(PREFIX).and_then(|r| r.strip_prefix('/')) else { return false };
    let Some((agent, file)) = rest.split_once('/') else { return true };
    let Some(page) = file.strip_suffix(".html") else { return false };
    let safe = |part: &str| !part.is_empty() && part != "." && part != ".." && !part.contains(['/', '\\', '\0']);
    !(safe(agent) && ID.is_match(page) && !page.ends_with('\n') && root(config).join(agent).join(file).is_file())
}

/// The agent's pages, the last changed first.
pub fn list_pages(config: &Config, agent: &str) -> Vec<Dict> {
    let folder = root(config).join(agent);
    let mut found = Vec::new();
    if folder.is_dir() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(page) = name.strip_suffix(".json").filter(|p| !p.is_empty()) else { continue };
            let meta = read_meta(&entry.path());
            if !meta.is_empty() && ID.is_match(page) && folder.join(format!("{page}.html")).is_file() {
                let mut item = Dict::new();
                item.insert("page".into(), json!(page));
                item.insert("path".into(), json!(media_path(agent, page)));
                for (k, v) in meta {
                    item.insert(k, v);
                }
                found.push(item);
            }
        }
    }
    // sorted(..., reverse=True) keeps equal keys in their order, as a stable sort on the reversed key does
    found.sort_by_key(|p| std::cmp::Reverse(tk::str_or_empty(p.get("updated"))));
    found
}

/// The maps (`m-<hex>`, maps.rs) a page of `agent` shows, by its `MEDIA:` path: its map cards' ids (`data-map`, as
/// `expand_maps` rebuilt them). Empty for anything else or a page not kept (made_files.rs: each map once in a reply).
pub fn maps_of(config: &Config, agent: &str, path: &str) -> Vec<String> {
    let Some(page) = path.strip_prefix(&format!("{PREFIX}/{agent}/")).and_then(|p| p.strip_suffix(".html")) else {
        return Vec::new();
    };
    if !ID.is_match(page) || page.ends_with('\n') {
        return Vec::new();
    }
    let Ok(html) = std::fs::read_to_string(root(config).join(agent).join(format!("{page}.html"))) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for found in MAP_ID.captures_iter(&html) {
        if !out.iter().any(|m| m == &found[1]) {
            out.push(found[1].to_string());
        }
    }
    out
}

pub fn source(config: &Config, agent: &str, page: &str) -> anyhow::Result<String> {
    let page = normalize(page);
    if !ID.is_match(&page) {
        return Err(unknown(&page));
    }
    tk::read_text(&root(config).join(agent).join(format!("{page}.source"))).map_err(|_| unknown(&page))
}

pub fn delete(config: &Config, agent: &str, page: &str) -> bool {
    let page = normalize(page);
    if !ID.is_match(&page) {
        return false;
    }
    let folder = root(config).join(agent);
    let mut removed = false;
    for suffix in [".html", ".source", ".json"] {
        let path = folder.join(format!("{page}{suffix}"));
        if path.is_file() && std::fs::remove_file(&path).is_ok() {
            removed = true;
        }
    }
    // what people typed in it goes with it (page_store.rs)
    if removed {
        crate::page_store::delete(config, agent, &page);
    }
    removed
}

/// A deleted agent: its pages go with it.
pub fn forget(config: &Config, agent: &str) {
    let folder = root(config).join(agent);
    let symlink = std::fs::symlink_metadata(&folder).map(|m| m.file_type().is_symlink()).unwrap_or(false);
    if folder.is_dir() && !symlink {
        let _ = std::fs::remove_dir_all(&folder);
    }
}

/// `datetime.fromisoformat(text).timestamp()` (a naive time is local, as Python takes it).
fn timestamp(text: &str) -> Option<f64> {
    let text = match text.strip_suffix('Z') {
        Some(t) => format!("{t}+00:00"),
        None => text.to_string(),
    };
    let utc = crate::store::fromisoformat(&text)?;
    let aware = text.len() > 10 && text.get(10..).map(|t| t.contains(['+', '-'])).unwrap_or(false);
    let mut seconds = utc.timestamp() as f64 + utc.timestamp_subsec_micros() as f64 / 1e6;
    if !aware {
        use chrono::{Local, Offset, TimeZone};
        let offset = Local.offset_from_utc_datetime(&utc.naive_utc()).fix().local_minus_utc();
        seconds -= offset as f64;
    }
    Some(seconds)
}

/// « 3 min », « 2 h », « 5 d » since the page last changed (for the agent's list).
pub fn age(meta: &Dict, now: Option<f64>) -> String {
    let updated = py::py_str(meta.get("updated").unwrap_or(&Value::Null));
    let Some(stamp) = timestamp(&updated) else { return "?".into() };
    let now = now.filter(|n| *n != 0.0).unwrap_or_else(py::time_time);
    let seconds = now - stamp;
    for (unit, size) in [("d", 86400.0), ("h", 3600.0), ("min", 60.0)] {
        if seconds >= size {
            return format!("{} {unit}", (seconds / size).floor() as i64);
        }
    }
    "now".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Alex's Tricount (04/12, on 1.2: « le bouton Ajouter ne marche pas »): the Android app makes inert, before any page
    /// is shown, `<link`, `<iframe`, `<frame`, `<object`, `<embed`, `<base` and the attributes `srcdoc`, `http-equiv`
    /// and `ping` (AgentPageLock.inert), blind, wherever they stand, a script's text included. guard.js's ` srcdoc =`
    /// became ` x-srcdoc =`, a syntax error: on Android the whole kit (Bip, its store, its guard) never ran, and no page
    /// using it worked. Nothing the kit carries may look like them (AgentPageLockTest checks the files the same way).
    #[test]
    fn the_kit_goes_through_the_android_inert_pass_unchanged() {
        let tags = Regex::new(r"(?i)<(?:link|iframe|frame|object|embed|base)").expect("valid regex");
        let words = Regex::new(r#"(?i)[\s/"'](?:srcdoc|http-equiv|ping)\s*="#).expect("valid regex");
        for store in [false, true] {
            let kit = kit_with(Some("health"), store, true);
            assert!(tags.find(&kit).is_none(), "{:?}", tags.find(&kit).map(|m| &kit[m.start().saturating_sub(60)..m.end() + 20]));
            assert!(words.find(&kit).is_none(), "{:?}", words.find(&kit).map(|m| &kit[m.start().saturating_sub(60)..m.end() + 20]));
        }
    }

    /// Obligatory (1.2, Alex 28/11 and 29/11): a page goes 7 days after its last change, unless it stays: a signet
    /// (the person's) or its agent kept it, linked to the Carnet, shared (a group's, an agent other people talk to),
    /// typed in by a person, kept up to date by its agent (page_data, a routine that names it). Red before: no page
    /// ever went by itself.
    #[test]
    fn a_page_goes_after_7_days_but_never_a_kept_live_shared_linked_or_typed_one() {
        use crate::config::AgentConfig;
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        for name in ["vie", "cuisine"] {
            let agent = AgentConfig { name: name.into(), display_name: name.to_uppercase(), ..Default::default() };
            config.agents.insert(name.into(), agent);
        }
        let html = "<h1>Page</h1><p>Une page.</p>";
        let make = |agent: &str, page: &str, mark: Option<&Mark>| {
            save_marked(&config, agent, html, page, Some(page), mark).unwrap();
        };
        for page in ["vieille", "signet", "gardee", "carnet", "sante", "typee", "vivante", "routine", "recente"] {
            make("vie", page, None);
        }
        make("vie", "groupe", Some(&Mark { group: true, asked_by: None, lang: "fr".into() }));
        make("cuisine", "partagee", None);
        set_kept(&config, "vie", "signet", Some("person")).unwrap();
        set_kept(&config, "vie", "gardee", Some("agent")).unwrap();
        set_link(&config, "vie", "carnet", Some(("p-1", "main")), false).unwrap();
        set_link(&config, "vie", "sante", None, true).unwrap();
        // a line typed by the person in its store, and one the agent wrote in another
        let add = crate::page_store::Op::Add { key: "notes".into(), id: "l1".into(), value: json!("ok") };
        crate::page_store::apply(&config, "vie", "typee", &add, None, "Alex").unwrap();
        crate::page_store::agent_write(&config, &config.agents["vie"], "vivante", &json!([{"op": "set", "key": "total", "value": 3}]))
            .unwrap();
        let maker = crate::routines::Maker::Person { muted: false };
        crate::routines::create(&config, "vie", "Point", "every day at 7:00", "Mets à jour la page routine.", None, maker).unwrap();
        // Cuisine is shared with a relative
        std::fs::write(PathBuf::from(config.data_dir()).join("households.json"), r#"{"households": {"lea": {"name": "Léa"}}}"#).unwrap();
        std::fs::write(PathBuf::from(config.data_dir()).join("agent-shares.json"), r#"{"shared": {"cuisine": ["lea"]}}"#).unwrap();
        // their last change 8 days ago, but for « recente »
        for (agent, page) in [("vie", "vieille"), ("vie", "signet"), ("vie", "gardee"), ("vie", "carnet"), ("vie", "sante"),
            ("vie", "typee"), ("vie", "vivante"), ("vie", "routine"), ("vie", "groupe"), ("cuisine", "partagee")] {
            let path = meta_path(&root(&config).join(agent), page);
            let mut meta = read_meta(&path);
            meta.insert("updated".into(), json!("2026-11-20T10:00:00+00:00"));
            std::fs::write(&path, py::dumps(&Value::Object(meta))).unwrap();
        }
        let now = timestamp("2026-11-28T10:00:01+00:00").unwrap();
        let gone = expire(&config, now);
        assert_eq!(gone, vec![("vie".to_string(), "vieille".to_string())]);
        let kept: Vec<String> = list_pages(&config, "vie").iter().map(|p| tk::str_or_empty(p.get("page"))).collect();
        for page in ["signet", "gardee", "carnet", "sante", "typee", "vivante", "routine", "groupe", "recente"] {
            assert!(kept.contains(&page.to_string()), "{page} went: {kept:?}");
        }
        assert!(!list_pages(&config, "cuisine").is_empty(), "a shared agent's page stays");
        let why = |agent: &str, page: &str| {
            let meta = read_meta(&meta_path(&root(&config).join(agent), page));
            stays(&config, agent, page, &meta)
        };
        assert_eq!(
            ["signet", "gardee", "carnet", "sante", "typee", "vivante", "routine", "groupe"].map(|p| why("vie", p)),
            [Some("kept"), Some("kept"), Some("notebook"), Some("notebook"), Some("typed"), Some("live"), Some("live"), Some("shared")]
        );
        assert_eq!(why("cuisine", "partagee"), Some("shared"));
        // the signet off: it goes at the next look; a new version keeps the signet
        make("vie", "signet", None);
        assert_eq!(why("vie", "signet"), Some("kept"), "kept across versions");
        set_kept(&config, "vie", "signet", None).unwrap();
        assert_eq!(why("vie", "signet"), None);
        assert!(expires_at(&config, "vie", "recente", &read_meta(&meta_path(&root(&config).join("vie"), "recente"))).is_some());
    }

    #[test]
    fn a_pages_maps_are_its_cards_ids() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let folder = root(&config).join("vie");
        std::fs::create_dir_all(&folder).unwrap();
        let card = |id: &str| {
            format!("<figure class=\"map-card\" data-map=\"{id}\"><img src=\"data:image/png;base64,AA\"></figure>")
        };
        let html = format!("<h1>Trajet</h1>{}{}{}", card("m-0123456789"), card("m-aaaaaaaaaa"), card("m-0123456789"));
        std::fs::write(folder.join("trajet.html"), html).unwrap();
        assert_eq!(maps_of(&config, "vie", "/bipagents/pages/vie/trajet.html"), vec!["m-0123456789", "m-aaaaaaaaaa"]);
        // another agent's, another folder's, a page not kept, a name that is not a page's
        assert!(maps_of(&config, "lea", "/bipagents/pages/vie/trajet.html").is_empty());
        assert!(maps_of(&config, "vie", "/envoi/trajet.html").is_empty());
        assert!(maps_of(&config, "vie", "/bipagents/pages/vie/absente.html").is_empty());
        assert!(maps_of(&config, "vie", "/bipagents/pages/vie/../vie/trajet.html").is_empty());
    }

    #[test]
    fn a_page_the_model_named_without_making_it_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let folder = root(&config).join("vie");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("point-du-jour.html"), "<h1>Point</h1>").unwrap();
        assert!(!missing(&config, "/bipagents/pages/vie/point-du-jour.html"));
        // 9/11, routine reports: names made up, never made
        for path in ["/bipagents/pages/vie/placeholder.html", "/bipagents/pages/vie/x.html", "/bipagents/pages/lea/point-du-jour.html",
                     "/bipagents/pages/vie/../vie/point-du-jour.html", "/bipagents/pages/x.html", "/bipagents/pages/vie/Point.html"] {
            assert!(missing(&config, path), "{path}");
        }
        // not the bridge's pages: not its to say
        for path in ["/envoi/x.html", "/bipagents/audio/vie/x.mp3", "/bipagents/pagesx/vie/x.html"] {
            assert!(!missing(&config, path), "{path}");
        }
    }

    #[test]
    fn slugs_and_ages() {
        assert_eq!(slug("Mon <b>titre</b>"), "mon-b-titre-b");
        assert_eq!(slug("!!!"), "page");
        let mut meta = Dict::new();
        meta.insert("updated".into(), json!("2026-10-21T07:00:00+00:00"));
        let t = timestamp("2026-10-21T07:00:00+00:00").unwrap();
        assert_eq!(age(&meta, Some(t + 30.0)), "now");
        assert_eq!(age(&meta, Some(t + 180.0)), "3 min");
        assert_eq!(age(&meta, Some(t + 7300.0)), "2 h");
        assert_eq!(age(&meta, Some(t + 5.0 * 86400.0)), "5 d");
        assert_eq!(age(&Dict::new(), None), "?");
    }

    #[test]
    fn a_page_made_for_a_relative_is_marked_and_keeps_its_mark() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let mark = Mark { group: true, asked_by: Some("Marie <3".into()), lang: "fr".into() };
        let made = save_marked(&config, "cuisine", "<h1>Menu</h1>", "Menu", None, Some(&mark)).unwrap();
        let page = made["page"].as_str().unwrap().to_string();
        assert_eq!(made["group"], json!(true));
        assert_eq!(made["asked_by"], json!("Marie <3"));
        let html = std::fs::read_to_string(root(&config).join("cuisine").join(format!("{page}.html"))).unwrap();
        // the policy first, the group's mark right after it, the line first in the body (her name escaped)
        assert!(html.contains(&format!("{}{GROUP_META}", *HEAD)));
        let body = html.find("<body>").unwrap();
        assert!(html[body..].starts_with("<body><div class=\"bip-asked\""));
        assert!(html.contains("Faite à la demande de Marie &lt;3</div><h1>Menu</h1>"));
        // the owner changes it later: still marked, once
        let again = save(&config, "cuisine", "<h1>Menu v2</h1>", "Menu", Some(&page)).unwrap();
        assert_eq!((again["version"].as_i64(), again["group"].clone()), (Some(2), json!(true)));
        let html = std::fs::read_to_string(root(&config).join("cuisine").join(format!("{page}.html"))).unwrap();
        assert_eq!(html.matches(GROUP_META).count(), 1);
        assert_eq!(html.matches("bip-asked").count(), 1);
        // a page of the owner's own: no mark at all
        let own = save(&config, "cuisine", "<h1>Budget</h1>", "Budget", None).unwrap();
        assert!(own.get("group").is_none() && own.get("asked_by").is_none());
        let html = std::fs::read_to_string(root(&config).join("cuisine").join("budget.html")).unwrap();
        assert!(!html.contains(GROUP_META) && !html.contains("bip-asked"));
        // a whole document of the agent's: the line right after its own <body …>
        let doc = apply_mark("<html><body class=\"x\"><p>a</p></body></html>",
                             &Mark { group: false, asked_by: Some("Paul".into()), lang: "en".into() });
        assert!(doc.starts_with("<html><body class=\"x\"><div class=\"bip-asked\""));
        assert!(doc.contains("Made at Paul\u{2019}s request</div><p>a</p>"));
    }

    /// Filming 18/11: a family conversation all in English, the family agent (made on a French place) made its first
    /// page in French. The page's line about who asked follows the page's own language (`<html lang>`), not the
    /// agent's default; a page that says none keeps the agent's.
    #[test]
    fn the_request_line_follows_the_pages_own_language() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        let mark = Mark { group: true, asked_by: Some("Lea".into()), lang: "fr".into() };
        let html = "<!doctype html><html lang=\"en-GB\"><body><h1>Saturday</h1></body></html>";
        let made = save_marked(&config, "famille", html, "Trip", None, Some(&mark)).unwrap();
        let page = made["page"].as_str().unwrap().to_string();
        let kept = std::fs::read_to_string(root(&config).join("famille").join(format!("{page}.html"))).unwrap();
        assert!(kept.contains("Made at Lea\u{2019}s request"), "{kept}");
        assert!(!kept.contains("Faite à la demande"));
        let made = save_marked(&config, "famille", "<h1>Samedi</h1>", "Sortie", None, Some(&mark)).unwrap();
        let page = made["page"].as_str().unwrap().to_string();
        let kept = std::fs::read_to_string(root(&config).join("famille").join(format!("{page}.html"))).unwrap();
        assert!(kept.contains("Faite à la demande de Lea"));
        // review 19/11: a body-only page (no <html lang>) in English, its words tell
        let english = "<h1>Saturday at the lake</h1><p class=\"sub\">For the whole family</p><ol class=\"timeline\">\
<li><b>Departure</b> at 9:00 from the house, with the bikes</li><li><b>Lunch</b> on the beach: bring the sandwiches and \
your hats</li><li>Back by 18:00, they have school on Monday</li></ol><script>var x = 'le les des et';</script>";
        let made = save_marked(&config, "famille", english, "Lake", None, Some(&mark)).unwrap();
        let page = made["page"].as_str().unwrap().to_string();
        let kept = std::fs::read_to_string(root(&config).join("famille").join(format!("{page}.html"))).unwrap();
        assert!(kept.contains("Made at Lea\u{2019}s request"), "{kept}");
        assert_eq!(page_language("<HTML class=x lang='de'>"), Some("de".to_string()));
        assert_eq!(page_language("<html lang=\"xx\">"), None);
        assert_eq!(page_language("<p>no html tag</p>"), None);
    }

    #[test]
    fn red_review_k_page_of_single_conversation_read_share_never_expires() {
        use crate::config::AgentConfig;
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.agents.insert("vie".into(), AgentConfig { name: "vie".into(), ..Default::default() });
        save_marked(&config, "vie", "<h1>Vacances</h1>", "vacances", Some("vacances"), None).unwrap();
        let far_future = py::time_time() + 30.0 * 86400.0;
        std::fs::write(
            PathBuf::from(config.data_dir()).join("read-shares.json"),
            json!({"shares": {"sh1": {"id": "sh1", "agent": "vie", "session": "s1", "thread": false, "ends": far_future}}}).to_string(),
        )
        .unwrap();
        let path = meta_path(&root(&config).join("vie"), "vacances");
        let mut meta = read_meta(&path);
        meta.insert("updated".into(), json!("2026-11-20T10:00:00+00:00"));
        std::fs::write(&path, py::dumps(&Value::Object(meta))).unwrap();
        let meta = read_meta(&path);
        assert_eq!(
            stays(&config, "vie", "vacances", &meta),
            Some("shared"),
            "single-conversation read share ignored by stays()"
        );
        let now = timestamp("2026-11-28T10:00:01+00:00").unwrap();
        assert!(expire(&config, now).is_empty(), "shared page expired after 7 days");
    }

    #[test]
    fn red_review_k_trigger_referenced_page_never_expires() {
        use crate::config::AgentConfig;
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("bridge.db").to_string_lossy().into_owned();
        config.agents.insert("vie".into(), AgentConfig { name: "vie".into(), ..Default::default() });
        save_marked(&config, "vie", "<h1>Tableau</h1>", "suivi-colis", Some("suivi-colis"), None).unwrap();
        std::fs::write(
            PathBuf::from(config.data_dir()).join("triggers.json"),
            json!({"triggers": [{"id": "t1", "agent": "vie", "name": "Colis", "prompt": "Mets à jour la page suivi-colis.", "kind": "mail", "enabled": true}]}).to_string(),
        )
        .unwrap();
        let path = meta_path(&root(&config).join("vie"), "suivi-colis");
        let mut meta = read_meta(&path);
        meta.insert("updated".into(), json!("2026-11-20T10:00:00+00:00"));
        std::fs::write(&path, py::dumps(&Value::Object(meta))).unwrap();
        let meta = read_meta(&path);
        assert_eq!(stays(&config, "vie", "suivi-colis", &meta), Some("live"), "trigger-referenced page ignored by stays()");
        let now = timestamp("2026-11-28T10:00:01+00:00").unwrap();
        assert!(expire(&config, now).is_empty(), "trigger-referenced page expired after 7 days");
    }
}
