//! Written language and spoken language differ (Alex 10/11): when a reply is listened to (Live, a reply to a voice
//! message, « Écouter »), the Bips must be clear for a human ear. Three parts, all here:
//!
//! - **the radio rules** (`radio_rule`): the essential first, structure announced, three things at most in a row,
//!   short sentences, spoken dates, rounded numbers, the key point again at the end; never a table, a long list, a
//!   link, a code or an address read out: shown, and said so. For a Live call in its brief (live_brief.rs, both apps
//!   put the brief in the call's prelude) and for a reply to a voice message in a hidden note joined to it
//!   (`voice_note`, live_brief.rs `message_notes`); never in the system prompt (its cache).
//! - **the hidden spoken version** of a very structured written reply: the agent ends it with `<!--bip:say …-->`
//!   (`SAY_RULE`, one line in the soul's block, and `REMINDER` with each message). It is never shown: the bridge takes it out wherever it passes a
//!   reply on (`SayFilter` in media.rs's `MediaFilter`: a run's and a Live turn's deltas, even when the mark is cut
//!   across deltas, and the end's `output`; `strip` for push notifications; the general `<!--bip:…-->` notes rule of
//!   the timeline, the Boîte, shares, search and the Carnet's reading of conversations) and gives it as `spoken` next
//!   to the text (the end event, the timeline's message items). The apps' « Écouter » and voice replies read `spoken`
//!   when there is one. Models also write it in other forms (05/12: « bip:sayJe regarde…</bip:say> », `<bip:say>…`,
//!   upper case): taken out the same way (`SayFilter`). A message that is only its spoken version shows its words.
//! - **the speech structure** (`structure`): without a spoken version, markdown's structure becomes spoken structure
//!   before the speech-text rules (tts.rs `prepare`, also `/v1/tts/prepare` for the phones' Bip voices): lists as
//!   « d'abord… ensuite… enfin » (three or fewer) or « premièrement… deuxièmement… » (announced), headings as short
//!   transitions, tables as « un tableau de N lignes » and their first row, code blocks and bare links named, not
//!   read (parentheses, abbreviations and numbers: numbers_fr.rs / speech_intl.rs, as before).

use std::sync::LazyLock;

use regex::Regex;

const CLOSE: &str = "-->";
const NAME: &str = "bip:say";

/// Where a mark ends: its note's `-->`, or the XML-like `</bip:say>` a model writes instead (05/12); at the end of a line
/// a close with a hyphen missing too (« —> », « -- > »: Mistral 5, 23/12), never inside one (« Lyon –> Paris »).
static CLOSING: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)-->|<\s*/\s*bip:say\s*>|(?:--?|[—–]) ?>[ \t]*\n"));
/// What models add right after a mark (Mistral 5 Nano, 13 of 55, 23/12): its close again in another form, a closing tag.
static AGAIN: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:\s*(?:-->|<(?:!--)?/[^<>\n]{0,24}>|\\n))+"));
/// Nothing but signs so far (« ) », « > », a code fence): shown only if words follow.
static SIGNS: LazyLock<Regex> = LazyLock::new(|| re(r"^[\s!-/:-@\[-`{-~—–]*(?:<(?:!--)?/[^<>\n]{0,24})?$"));
/// Where a `<bip:say>` mark ends: its own tag only (« <bip:say>A --> B</bip:say> »).
static TAG_CLOSING: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<\s*/\s*bip:say\s*>"));

/// What the agent reads in its soul (souls.rs, the language block): a spoken version for structured replies only.
/// Short: paid on every call.
pub const SAY_RULE: &str = "Only a long structured written reply (a list of more than 3 items, a table, several \
links, or over 150 words) ends with its hidden spoken version, read aloud when it is listened to, the sentences inside \
the mark: <!--bip:say 2 or 3 short spoken sentences, what is there and the essential, never the list itself-->. Any \
other reply has none (a short answer, a number, thanks, small talk), nor a voice call.";

/// The rule again in a few words, the last note before the person's words (live_brief.rs `message_notes`; the turn that
/// tells them a finished work, background_turn.rs `with_line_rule`). Alex 23/12: no summary on 50 long replies in a row,
/// the rule in every prompt. Models copy the conversation's own long replies rather than a line read thousands of words
/// before: after a few without, most have none, whatever the rule's words or its place in the prompt. Read last, it is
/// followed (bench: passation-pro/briefs/resume-ecouter-132). It names the mark: an agent whose soul the bridge doesn't
/// write read « hidden » alone and made up its own (« [AUDIO] … », « <!-- Version vocale : … »: 22 replies of 180, 24/12).
pub const REMINDER: &str = "<!--bip:listen A long or list reply always ends with its spoken version, 2 or 3 sentences in \
a hidden bip:say comment like this one; a short one never.-->";

// Both engines' live deltas and saved replies pass through SayFilter before display.
// Keep tool payloads out of the spoken version and attachment extraction too.
static TOOL_TAG: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)<\s*(/?)\s*(?:",
        r"[|｜]\s*DSML\s*[|｜]\s*(?<dsml>\w*)|",
        r"[|｜]\s*tool[▁_](?<native>calls?)[▁_](?:begin|(?<end>end))|[|｜]\s*tool[▁_]sep|",
        r"(?:(?<call>tool_call)|arg_key|arg_value|tool_calls|tool_response|function_calls?|invoke|parameter)",
        r"(?:\s|/?>|$))"
    ))
});

/// Suppress a whole call, even if malformed or split across deltas. Only its outer
/// closing tag resumes display. A missing close discards the rest of this message.
#[derive(Debug, Default)]
struct ToolMarkup {
    partial: String,
    hidden: Option<String>,
}

impl ToolMarkup {
    fn finish_tag(&mut self, out: &mut String) {
        if let Some(tag) = TOOL_TAG.captures(&self.partial) {
            // Ordinary XML loses only the tag. Only a call opens a hidden block.
            let name = tag.name("dsml").or(tag.name("native")).or(tag.name("call"));
            let name = name.map(|m| m.as_str().to_ascii_lowercase());
            if &tag[1] == "/" || tag.name("end").is_some() {
                if self.hidden == name {
                    self.hidden = None;
                }
            } else if self.hidden.is_none() && !self.partial.ends_with("/>") {
                self.hidden = name;
            }
        } else if self.hidden.is_none() {
            out.push_str(&self.partial);
        }
        self.partial.clear();
    }

    fn feed(&mut self, chunk: &str) -> String {
        let mut out = String::new();
        for piece in chunk.split_inclusive(['<', '>']) {
            let part = piece.strip_suffix('<').unwrap_or(piece);
            if self.partial.is_empty() {
                if self.hidden.is_none() {
                    out.push_str(part);
                }
            } else {
                self.partial.push_str(part);
                // A comparison like "a < b" must not hold back the next line's code fence.
                let start = self.partial[1..].trim_start();
                let plain_line = piece.ends_with('\n')
                    && !start.trim_start_matches('/').trim_start().starts_with(['|', '｜'])
                    && !TOOL_TAG.is_match(&self.partial);
                let ordinary = matches!(start.as_bytes().first(), Some(b'!' | b'0'..=b'9'));
                if piece.ends_with(['<', '>']) || plain_line || ordinary {
                    self.finish_tag(&mut out);
                }
            }
            if piece.ends_with('<') {
                self.partial.push('<');
            }
        }
        out
    }
}

/// Whether the shared display filter may have something to remove.
pub fn has_mark(text: &str) -> bool {
    text.as_bytes().windows(NAME.len()).any(|w| w.eq_ignore_ascii_case(NAME.as_bytes()))
        || (text.contains('<') && TOOL_TAG.is_match(text))
}

/// A text without its spoken versions, and those (joined; a mark never closed takes the rest of the text). A text
/// that is only marks shows their words (`SayFilter::finish`).
pub fn split(text: &str) -> (String, Option<String>) {
    if !has_mark(text) {
        return (text.to_string(), None);
    }
    let mut filter = SayFilter::default();
    let mut shown = filter.feed(text);
    shown.push_str(&filter.finish());
    let shown = match (filter.given, filter.spoken().is_some()) {
        (true, _) => shown.trim().to_string(),
        (_, true) => shown.trim_end().to_string(),
        _ => shown,
    };
    (shown, filter.spoken())
}

/// Whether a text's spoken versions may be cut from it for good (jobs.rs `repair_reports` rewrites reports on disk):
/// no mark left open at its end but the soul's own note (`<!--bip:say …`, cut as before). Another form never closed
/// may be words naming the mark: shown, it is cut all the same, but read again each time from the words kept.
pub fn closed(text: &str) -> bool {
    // The display filter must not cause old reports with tool markup to be rewritten on disk.
    if TOOL_TAG.is_match(text) {
        return false;
    }
    let mut filter = SayFilter::default();
    filter.feed_spoken(text);
    !(filter.inside || filter.rest) || filter.form == Form::Note
}

/// A text without its spoken versions.
pub fn strip(text: &str) -> String {
    split(text).0
}

/// The spoken versions taken out of a text that comes in pieces (a run's deltas): what may still become a mark is
/// held back until it is known. The mark as the soul teaches it (`<!--bip:say …-->`, spaces after `<!--` too), and as
/// models also write it (Alex 05/12, a first bubble « bip:sayJe regarde la vidéo…</bip:say> »): `<bip:say>…`, a bare
/// `bip:say…` at the start of the message or of a line (never inside a sentence), closed by `-->` or `</bip:say>`
/// (`<bip:say>` by `</bip:say>` only), in any case; these forms never in code (a block, or inline). A message that is
/// only marks (no words of its own) shows their words: its text and its spoken version alike, never an empty bubble.
#[derive(Debug)]
pub struct SayFilter {
    tools: ToolMarkup,
    fence: Option<(char, usize)>,
    held: String,
    inside: bool,
    /// An empty mark met (`<!--bip:say-->`, 10/11: GLM wrote its spoken version after it): the rest is spoken.
    rest: bool,
    /// A mark just closed: what follows is still its own until it has words (`AGAIN`, `SIGNS`).
    closed: bool,
    /// The form of the last mark opened.
    form: Form,
    /// The next character starts a line (the message's first, or one after a newline): a bare `bip:say` opens a mark
    /// only there.
    line_start: bool,
    /// What the message showed so far (whether it has words of its own).
    shown: String,
    /// The marks' words as written: the message's text when it has none of its own.
    marks: Vec<String>,
    /// Those words were given as the message's text.
    given: bool,
    spoken: Vec<String>,
}

impl Default for SayFilter {
    fn default() -> Self {
        SayFilter {
            tools: ToolMarkup::default(),
            fence: None,
            held: String::new(),
            inside: false,
            rest: false,
            closed: false,
            form: Form::Note,
            line_start: true,
            shown: String::new(),
            marks: Vec::new(),
            given: false,
            spoken: Vec::new(),
        }
    }
}

impl SayFilter {
    /// A piece of text as it can be shown now.
    pub fn feed(&mut self, chunk: &str) -> String {
        if self.fence.is_none() && !chunk.contains('\n') {
            return self.feed_line(chunk);
        }
        let mut out = String::new();
        for part in chunk.split_inclusive('\n') {
            let before = self.shown.len();
            if self.fence.is_some() {
                self.show(&mut out, part);
            } else {
                out.push_str(&self.feed_line(part));
            }
            // Read only completed, visible lines. A fence in a hidden tool payload
            // cannot make its arguments visible. Delimiters can span several deltas.
            if self.shown.len() > before && self.shown.ends_with('\n') && self.tools.hidden.is_none() {
                let line = self.shown[..self.shown.len() - 1].rsplit('\n').next().unwrap_or("").trim();
                if let Some(marker @ ('`' | '~')) = line.chars().next() {
                    let rest = line.trim_start_matches(marker);
                    let width = line.len() - rest.len();
                    match self.fence {
                        None if width >= 3 => self.fence = Some((marker, width)),
                        Some((open, n)) if open == marker && width >= n && rest.is_empty() => self.fence = None,
                        _ => {}
                    }
                }
            }
        }
        out
    }

    fn feed_line(&mut self, chunk: &str) -> String {
        if self.tools.partial.is_empty() && self.tools.hidden.is_none() && !chunk.contains('<') {
            return self.feed_spoken(chunk);
        }
        let clean = self.tools.feed(chunk);
        self.feed_spoken(&clean)
    }

    fn feed_spoken(&mut self, chunk: &str) -> String {
        let mut text = std::mem::take(&mut self.held);
        text.push_str(chunk);
        let mut out = String::new();
        let mut rest = text.as_str();
        loop {
            if self.rest {
                self.held = rest.to_string();
                return out;
            }
            if self.inside {
                let closing = if self.form == Form::Tag { &TAG_CLOSING } else { &CLOSING };
                let Some(close) = closing.find(rest) else {
                    self.held = rest.to_string();
                    return out;
                };
                self.rest = !self.said(&rest[..close.start()]);
                (self.closed, self.inside) = (true, false);
                rest = &rest[close.end() - usize::from(close.as_str().ends_with('\n'))..];
                continue;
            }
            if self.closed {
                rest = &rest[AGAIN.find(rest).map_or(0, |m| m.end())..];
                if SIGNS.is_match(rest) {
                    self.held = rest.to_string();
                    return out;
                }
                self.closed = false;
            }
            match self.find_open(rest) {
                Open::At(at, len, form) => {
                    self.show(&mut out, &rest[..at]);
                    rest = &rest[at + len..];
                    (self.inside, self.form) = (true, form);
                }
                Open::Maybe(at) => {
                    self.show(&mut out, &rest[..at]);
                    self.held = rest[at..].to_string();
                    return out;
                }
                Open::No => {
                    self.show(&mut out, rest);
                    return out;
                }
            }
        }
    }

    /// The end of the text: what was held back and never became a mark (a mark never closed is spoken, not shown);
    /// the marks' words when the text has none of its own.
    pub fn finish(&mut self) -> String {
        let mut tail = String::new();
        if !self.tools.partial.is_empty() {
            self.tools.finish_tag(&mut tail);
        }
        self.tools.hidden = None;
        let mut out = if tail.is_empty() { tail } else { self.feed_spoken(&tail) };
        let held = std::mem::take(&mut self.held);
        if self.inside || self.rest {
            self.said(&held);
        } else if !self.closed {
            self.show(&mut out, &held);
        }
        (self.inside, self.rest, self.closed) = (false, false, false);
        if !self.given && !self.marks.is_empty() && !has_words(&self.shown) {
            self.given = true;
            let words = self.marks.join("\n\n");
            self.show(&mut out, &words);
        }
        out
    }

    /// A message of the reply over (its model call ended on a tool call: media.rs at `tool.started`): its end as
    /// `finish` gives it, and the next message starts afresh, its own words, marks and spoken version.
    pub fn cut(&mut self) -> String {
        let out = self.finish();
        *self = SayFilter::default();
        out
    }

    /// The spoken versions met so far.
    pub fn spoken(&self) -> Option<String> {
        let all = self.spoken.join(" ");
        (!all.is_empty()).then_some(all)
    }

    fn show(&mut self, out: &mut String, words: &str) {
        if words.is_empty() {
            return;
        }
        out.push_str(words);
        self.shown.push_str(words);
        self.line_start = words.ends_with('\n');
    }

    /// A mark's words (a `>` or `:` after its name is the mark's): kept; whether there were any.
    fn said(&mut self, words: &str) -> bool {
        let words = words.trim_start();
        let words = words.strip_prefix(['>', ':']).unwrap_or(words).trim();
        // what is left of a close with a hyphen too many or too few (« .---> », « .> »)
        let words = words.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '>' | '—' | '–'));
        if words.is_empty() {
            return false;
        }
        self.marks.push(words.to_string());
        self.spoken.push(words.split_whitespace().collect::<Vec<_>>().join(" "));
        true
    }

    /// The first mark's opening in `text`, or where one may still start. A form other than the soul's own note never
    /// opens in code (a block, or inline: words naming the mark).
    fn find_open(&self, text: &str) -> Open {
        let mut starts_line = self.line_start;
        for (i, c) in text.char_indices() {
            let found = match c {
                '<' => tagged_opening(&text[i..]),
                _ if starts_line => bare_opening(&text[i..]).filter(|_| !self.in_code(&text[..i])),
                _ => None,
            };
            starts_line = c == '\n';
            match found {
                Some(Some((_, form))) if form != Form::Note && self.in_code(&text[..i]) => {}
                Some(Some((len, form))) => return Open::At(i, len, form),
                Some(None) => return Open::Maybe(i),
                None => {}
            }
        }
        Open::No
    }

    /// Fenced code bypasses this filter. An odd number of backticks on this line opens inline code.
    fn in_code(&self, before: &str) -> bool {
        let line = self.shown.rsplit('\n').next().unwrap_or_default();
        (line.matches('`').count() + before.matches('`').count()) % 2 == 1
    }
}

/// Whether a message shows words of its own: anything but spaces and the apps' notes (`<!--bip:…-->`).
fn has_words(shown: &str) -> bool {
    !crate::threads::timeline::NOTES.replace_all(shown, "").trim().is_empty()
}

enum Open {
    /// A mark starts at this byte, its opening this long, in this form.
    At(usize, usize, Form),
    /// What starts at this byte may still become one.
    Maybe(usize),
    No,
}

/// How a mark opened.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Form {
    /// `<!--bip:say ` or `<!--bip:say-->`, as the soul teaches it.
    Note,
    /// Another `<!--…bip:say` (another case, no space after it).
    Loose,
    /// `<bip:say…`: closed by `</bip:say>` only.
    Tag,
    /// `bip:say…` starting a line.
    Bare,
}

enum Eat<'a> {
    /// The word, then this.
    Done(&'a str),
    /// The text ends inside the word.
    More,
    No,
}

/// `word` (any case) at the start of `text`.
fn eat<'a>(text: &'a str, word: &str) -> Eat<'a> {
    let n = word.len().min(text.len());
    if !text.as_bytes()[..n].eq_ignore_ascii_case(&word.as_bytes()[..n]) {
        Eat::No
    } else if n < word.len() {
        Eat::More
    } else {
        Eat::Done(&text[n..])
    }
}

/// `<!--`, spaces, `bip:say`; or `<bip:say` (`<bip:say>…</bip:say>`): Some(Some(the opening's length, its form)),
/// Some(None) when the text ends before it is known, None when it is not one.
fn tagged_opening(text: &str) -> Option<Option<(usize, Form)>> {
    match eat(text, "<!--") {
        Eat::Done(rest) => {
            let rest = rest.trim_start();
            let Some((len, after)) = named(text, rest)? else { return Some(None) };
            // the soul's own note: `bip:say` then a space or `-->` (its next character tells)
            let exact = rest.starts_with(NAME);
            return Some(match after.chars().next() {
                None => None,
                Some(c) if exact && c.is_whitespace() => Some((len, Form::Note)),
                Some('-') if exact && after.starts_with(CLOSE) => Some((len, Form::Note)),
                Some('-') if exact && CLOSE.starts_with(after) => None,
                Some(_) => Some((len, Form::Loose)),
            });
        }
        Eat::More => return Some(None),
        Eat::No => {}
    }
    let rest = text.strip_prefix('<')?;
    Some(named(text, rest)?.map(|(len, _)| (len, Form::Tag)))
}

/// A line's spaces, then `bip:say`.
fn bare_opening(text: &str) -> Option<Option<(usize, Form)>> {
    Some(named(text, text.trim_start_matches([' ', '\t']))?.map(|(len, _)| (len, Form::Bare)))
}

/// The mark's name at the start of `rest` (the end of `text`): the opening's length from `text`'s start and what
/// follows it; Some(None) when the text ends before it is known.
fn named<'a>(text: &str, rest: &'a str) -> Option<Option<(usize, &'a str)>> {
    match eat(rest, NAME) {
        Eat::Done(after) => Some(Some((text.len() - after.len(), after))),
        Eat::More => Some(None),
        Eat::No => None,
    }
}

/// The radio rules (Alex 10/11), the instructions in English and their examples in the agent's language. `live`: a
/// call (what is shown goes to the conversation with `after_call`), else a reply that will be listened to.
pub fn radio_rule(lang: &str, live: bool) -> String {
    let [three, eight, date, round, again] = examples(lang);
    let show = if live {
        "use after_call before promising it, wait for « Noted » (all you write here is said aloud)"
    } else {
        "keep it in your written reply with its hidden spoken version"
    };
    format!(
        "Spoken, for the ear: the essential first in one sentence, details only if asked. Short sentences, one idea \
each. Several things: announce them ({three}); three at most in a row, more: say how many and show them ({eight}). \
Never read out a table, a long list, a link, a code or an address: {show}, and say so with the key fact. Dates and \
times as spoken ({date}, never 12/11 09:00); round when it changes nothing ({round}). A long answer ends on its key \
point again ({again})."
    )
}

/// The note joined to a voice message (live_brief.rs `message_notes`): its reply will be listened to.
pub fn voice_note(lang: &str) -> String {
    format!(
        "<!--bip:voice\nYour person sent a voice message: your reply will be listened to. {}\n-->",
        radio_rule(lang, false)
    )
}

fn examples(lang: &str) -> [&'static str; 5] {
    match lang {
        "fr" => [
            "« J'ai trois choses. D'abord…, ensuite…, pour finir… »",
            "« J'en ai trouvé huit, je te mets la liste dans la conversation »",
            "« jeudi à 9 h »",
            "« environ 420 euros »",
            "« Donc : plombier jeudi 9 h »",
        ],
        "de" => [
            "« Ich habe drei Dinge. Erstens…, dann…, zum Schluss… »",
            "« Ich habe acht gefunden, die Liste schreibe ich dir in den Chat »",
            "« Donnerstag um 9 »",
            "« etwa 420 Euro »",
            "« Also: Klempner Donnerstag um 9 »",
        ],
        "es" => [
            "« Tengo tres cosas. Primero…, luego…, para terminar… »",
            "« He encontrado ocho, te pongo la lista en la conversación »",
            "« el jueves a las 9 »",
            "« unos 420 euros »",
            "« O sea: fontanero el jueves a las 9 »",
        ],
        _ => [
            "« I have three things. First…, then…, finally… »",
            "« I found eight, I'll put the list in our chat »",
            "« Thursday at 9 »",
            "« about 420 euros »",
            "« So: plumber Thursday at 9 »",
        ],
    }
}

/// The words a spoken structure uses, per language.
struct Words {
    /// Three items or fewer.
    few: [&'static str; 3],
    /// More, announced (`count`).
    ordinals: [&'static str; 10],
    then: &'static str,
    count: fn(usize) -> String,
    table: fn(usize) -> String,
    first_row: &'static str,
    detail: &'static str,
    code: &'static str,
    link: &'static str,
    links: &'static str,
}

fn words(lang: &str) -> Words {
    match lang {
        "fr" => Words {
            few: ["D'abord", "Ensuite", "Enfin"],
            ordinals: [
                "Premièrement",
                "Deuxièmement",
                "Troisièmement",
                "Quatrièmement",
                "Cinquièmement",
                "Sixièmement",
                "Septièmement",
                "Huitièmement",
                "Neuvièmement",
                "Dixièmement",
            ],
            then: "Puis",
            count: |n| format!("Il y a {n} points."),
            table: |n| if n == 1 { "Un tableau d'une ligne.".into() } else { format!("Un tableau de {n} lignes.") },
            first_row: "Première ligne :",
            detail: "Le détail est dans le message.",
            code: "Il y a un bout de code dans le message.",
            link: "Le lien est dans le message.",
            links: "Les liens sont dans le message.",
        },
        "de" => Words {
            few: ["Zuerst", "Dann", "Zum Schluss"],
            ordinals: [
                "Erstens",
                "Zweitens",
                "Drittens",
                "Viertens",
                "Fünftens",
                "Sechstens",
                "Siebtens",
                "Achtens",
                "Neuntens",
                "Zehntens",
            ],
            then: "Dann",
            count: |n| format!("Es sind {n} Punkte."),
            table: |n| {
                if n == 1 {
                    "Eine Tabelle mit einer Zeile.".into()
                } else {
                    format!("Eine Tabelle mit {n} Zeilen.")
                }
            },
            first_row: "Erste Zeile:",
            detail: "Die Details stehen in der Nachricht.",
            code: "In der Nachricht steht ein Stück Code.",
            link: "Der Link steht in der Nachricht.",
            links: "Die Links stehen in der Nachricht.",
        },
        "es" => Words {
            few: ["Primero", "Luego", "Por último"],
            ordinals: [
                "Primero", "Segundo", "Tercero", "Cuarto", "Quinto", "Sexto", "Séptimo", "Octavo", "Noveno", "Décimo",
            ],
            then: "Luego",
            count: |n| format!("Hay {n} puntos."),
            table: |n| if n == 1 { "Una tabla de una fila.".into() } else { format!("Una tabla de {n} filas.") },
            first_row: "Primera fila:",
            detail: "El detalle está en el mensaje.",
            code: "Hay un trozo de código en el mensaje.",
            link: "El enlace está en el mensaje.",
            links: "Los enlaces están en el mensaje.",
        },
        "nl" => Words {
            few: ["Eerst", "Dan", "Tot slot"],
            ordinals: [
                "Ten eerste",
                "Ten tweede",
                "Ten derde",
                "Ten vierde",
                "Ten vijfde",
                "Ten zesde",
                "Ten zevende",
                "Ten achtste",
                "Ten negende",
                "Ten tiende",
            ],
            then: "Dan",
            count: |n| format!("Er zijn {n} punten."),
            table: |n| if n == 1 { "Een tabel met één rij.".into() } else { format!("Een tabel met {n} rijen.") },
            first_row: "Eerste rij:",
            detail: "De details staan in het bericht.",
            code: "Er staat een stukje code in het bericht.",
            link: "De link staat in het bericht.",
            links: "De links staan in het bericht.",
        },
        _ => Words {
            few: ["First", "Then", "Finally"],
            ordinals: ["First", "Second", "Third", "Fourth", "Fifth", "Sixth", "Seventh", "Eighth", "Ninth", "Tenth"],
            then: "Then",
            count: |n| format!("There are {n} items."),
            table: |n| if n == 1 { "A table with one row.".into() } else { format!("A table with {n} rows.") },
            first_row: "First row:",
            detail: "The details are in the message.",
            code: "There is a piece of code in the message.",
            link: "The link is in the message.",
            links: "The links are in the message.",
        },
    }
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid regex")
}

/// A code block with code in it (a lone fence, a call's sentence cut there, is left to the speech rules).
static FENCE: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)```[^\n]*\n(.*?)(?:```|\z)"));
static ITEM: LazyLock<Regex> = LazyLock::new(|| re(r"^(\s*)(?:[-*+•▪◦]|\d{1,3}[.)])\s+(.*)$"));
static HEADING: LazyLock<Regex> = LazyLock::new(|| re(r"^\s{0,3}#{1,6}\s+(.+?)\s*#*\s*$"));
static BOLD_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*(?:\*\*|__)([^*_\n.!?]{1,40}?)(?:\*\*|__)\s*:?\s*$"));
static TABLE_SEP: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*\|?\s*:?-{2,}:?\s*(?:\|\s*:?-{2,}:?\s*)*\|?\s*$"));
static LINK: LazyLock<Regex> = LazyLock::new(|| re(r"!?\[([^\]\n]+)\]\([^)\n]*\)"));
static AUTOLINK: LazyLock<Regex> = LazyLock::new(|| re(r"<((?:https?://|www\.)[^>\s]+)>"));
static BARE_URL: LazyLock<Regex> = LazyLock::new(|| re(r"\b(?:https?://|www\.)[^\s)\]>]+"));
static BLANKS: LazyLock<Regex> = LazyLock::new(|| re(r"\n{3,}"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| re(r"[ \t]{2,}"));

fn is_row(line: &str) -> bool {
    line.matches('|').count() >= 2
}

fn cells(line: &str) -> Vec<String> {
    line.trim().trim_matches('|').split('|').map(|c| c.trim().to_string()).collect()
}

/// A markdown text with its structure said in words (`lang`: fr, en, de, es, nl): see the module's doc. A plain text
/// is unchanged; a single list item stays as it is (a call's sentences come one by one).
pub fn structure(text: &str, lang: &str) -> String {
    let w = words(lang);
    let text = text.replace("\r\n", "\n");
    let text = FENCE.replace_all(&text, |c: &regex::Captures| match c[1].trim().is_empty() {
        true => c[0].to_string(),
        false => format!("\n\n{}\n\n", w.code),
    });
    let text = LINK.replace_all(&text, "$1");
    let text = AUTOLINK.replace_all(&text, "$1");
    let urls = BARE_URL.find_iter(&text).count();
    let text = BARE_URL.replace_all(&text, "");
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        // a table: its header, its separator, its rows
        if is_row(line) && lines.get(i + 1).is_some_and(|l| TABLE_SEP.is_match(l)) {
            let header = cells(line);
            let mut rows = Vec::new();
            i += 2;
            while i < lines.len() && is_row(lines[i]) {
                rows.push(cells(lines[i]));
                i += 1;
            }
            out.push(String::new());
            out.push((w.table)(rows.len()));
            if let Some(first) = rows.first() {
                let said: Vec<String> = header
                    .iter()
                    .zip(first)
                    .filter(|(_, c)| !c.is_empty())
                    .map(|(h, c)| match (h.is_empty(), lang) {
                        (true, _) => c.clone(),
                        (_, "fr") => format!("{h} : {c}"),
                        _ => format!("{h}: {c}"),
                    })
                    .collect();
                out.push(format!("{} {}.", w.first_row, said.join(", ")));
                if rows.len() > 1 {
                    out.push(w.detail.to_string());
                }
            }
            out.push(String::new());
            continue;
        }
        // a list: its items (a deeper line or item joins the one above), blank lines between them allowed
        if let Some(first) = ITEM.captures(line) {
            let depth = first[1].len();
            let mut items: Vec<String> = vec![first[2].trim().to_string()];
            let mut j = i + 1;
            let mut end = j;
            while j < lines.len() {
                let next = lines[j];
                if next.trim().is_empty() {
                    j += 1;
                    continue;
                }
                match ITEM.captures(next) {
                    Some(c) if c[1].len() <= depth => items.push(c[2].trim().to_string()),
                    Some(c) => join(items.last_mut(), c[2].trim()),
                    None if next.starts_with([' ', '\t']) && j == end => join(items.last_mut(), next.trim()),
                    None => break,
                }
                j += 1;
                end = j;
            }
            if items.len() < 2 {
                out.push(line.to_string());
                i += 1;
                continue;
            }
            out.push(String::new());
            let n = items.len();
            if n > 3 {
                out.push((w.count)(n));
            }
            for (k, item) in items.iter().enumerate() {
                let lead = if n <= 3 { w.few[k] } else { w.ordinals.get(k).copied().unwrap_or(w.then) };
                out.push(format!("{lead}, {}", stopped(item)));
                out.push(String::new());
            }
            i = end;
            continue;
        }
        if let Some(c) = HEADING.captures(line).or_else(|| BOLD_LINE.captures(line)) {
            out.push(String::new());
            out.push(format!("{} :", c[1].trim().trim_end_matches([':', '.']).trim_end()));
            i += 1;
            continue;
        }
        out.push(line.to_string());
        i += 1;
    }
    let mut text = out.iter().map(|l| SPACES.replace_all(l.trim_end(), " ")).collect::<Vec<_>>().join("\n");
    if urls > 0 {
        text.push_str("\n\n");
        text.push_str(if urls == 1 { w.link } else { w.links });
    }
    BLANKS.replace_all(text.trim(), "\n\n").into_owned()
}

/// An item ended with a full stop (« Lait » → « Lait. »), so each is said apart.
fn stopped(item: &str) -> String {
    let item = item.trim_end();
    if item.ends_with(['.', '!', '?', '…', ':', ';']) {
        item.to_string()
    } else {
        format!("{item}.")
    }
}

fn join(item: Option<&mut String>, more: &str) {
    if let Some(item) = item {
        item.push_str(", ");
        item.push_str(more);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn streamed(text: &str, step: usize) -> (String, Option<String>) {
        let mut filter = SayFilter::default();
        let chars: Vec<char> = text.chars().collect();
        let mut shown = String::new();
        for piece in chars.chunks(step) {
            shown.push_str(&filter.feed(&piece.iter().collect::<String>()));
        }
        shown.push_str(&filter.finish());
        (shown, filter.spoken())
    }

    #[test]
    fn tool_payloads_never_reach_display_or_speech_even_across_deltas() {
        for call in [
            "<｜DSML｜calls>\n<｜DSML｜invoke name=\"x\">secret</｜DSML｜invoke>\n</｜DSML｜calls>",
            "< | DSML | function_calls>unreadable</ | DSML | function_calls>",
            "<|DSML|invoke name=\"x\">secret</|DSML|invoke>",
            "<tool_call>broken\nMEDIA:/secret\n<!--bip:say secret--></tool_call>",
            "<tool_call><arg_key>key</arg_key><arg_value>secret</arg_value></tool_call>",
            "<|tool▁calls▁begin|><|tool▁call▁begin|>function<|tool▁sep|>x<|tool▁call▁end|><|tool▁calls▁end|>",
            "<｜tool_call_begin｜>secret<｜tool_call_end｜>",
        ] {
            let text = format!("Before{call} after.");
            assert_eq!(split(&text), ("Before after.".into(), None));
            assert_eq!(strip(call), "");
            for step in [1, 2, 5, 17] {
                assert_eq!(streamed(&text, step), split(&text), "{call}, step {step}");
            }
        }
        for broken in ["<tool_call>unfinished", "< | DSML | calls>bad", "<arg_key", "<|tool▁calls▁begin|>"] {
            let mut filter = SayFilter::default();
            assert_eq!(filter.feed(&format!("Before{broken}")), "Before");
            assert_eq!(filter.cut(), "");
            assert_eq!(filter.feed("Next."), "Next.");
        }
    }

    fn assert_display(text: &str, expected: &str) {
        assert_eq!(split(text), (expected.to_owned(), None));
        for step in [1, 2, 5, 17] {
            assert_eq!(streamed(text, step), (expected.to_owned(), None), "step {step}");
        }
    }

    #[test]
    fn xml_parameters_keep_their_values() {
        assert_display(r#"En XML : <parameter name="timeout">30</parameter> puis la suite."#, "En XML : 30 puis la suite.");
    }

    #[test]
    fn xml_in_a_code_fence_is_literal() {
        let xml = "```xml\n<invoke>\n  <parameter name=\"timeout\">30</parameter>\n</invoke>\n```";
        assert_display(xml, xml);
        let after_comparison = format!("a < b\n{xml}");
        assert_display(&after_comparison, &after_comparison);
    }

    #[test]
    fn a_custom_element_is_not_an_invoke() {
        let text = "Le composant <invoke-button> est cassé. Suite du message.";
        assert_display(text, text);
    }

    #[test]
    fn a_function_calls_tag_does_not_swallow_the_explanation() {
        assert_display("Use <function_calls> as wrapper. Then more text.", "Use  as wrapper. Then more text.");
    }

    #[test]
    fn mixed_case_xml_does_not_swallow_the_next_sentence() {
        assert_display("Le texte <Parameter> majuscule. Suite.", "Le texte  majuscule. Suite.");
    }

    #[test]
    fn only_a_real_call_hides_argument_values() {
        let args = "<arg_key>key</arg_key><arg_value>value</arg_value>";
        assert_display(args, "keyvalue");
        assert_display(&format!("<tool_call>{args}</tool_call>"), "");
        assert_display("<tool_response>text</tool_response>", "text");
    }

    #[test]
    fn fences_protect_examples_but_not_real_calls_afterwards() {
        for fence in ["```", "~~~~"] {
            let code = format!("{fence}xml\n<tool_call>example</tool_call>\n<｜DSML｜calls>\n<|tool▁calls▁begin|>\n{fence}\n");
            let reply = format!("{code}Paris<｜DSML｜calls>broken</｜DSML｜calls> → Da Nang.");
            assert_display(&reply, &format!("{code}Paris → Da Nang."));
        }
        assert_display("Paris<tool_call>\n```json\n{}\n```\n</tool_call> → Da Nang.", "Paris → Da Nang.");
    }

    #[test]
    fn the_spoken_version_never_shows_whatever_the_cuts() {
        let reply =
            "Trois hôtels :\n- A, 95 €\n- B, 120 €\n- C, 140 €\n\n<!--bip:say J'ai trouvé trois hôtels. Le moins \
cher, A, a une terrasse : 95 euros.-->";
        let spoken = Some("J'ai trouvé trois hôtels. Le moins cher, A, a une terrasse : 95 euros.".to_string());
        assert_eq!(split(reply), ("Trois hôtels :\n- A, 95 €\n- B, 120 €\n- C, 140 €".to_string(), spoken.clone()));
        for step in [1, 2, 3, 5, 7, 11, 64] {
            let (shown, said) = streamed(reply, step);
            assert_eq!(said, spoken, "step {step}");
            assert!(!shown.contains("bip") && !shown.contains("<!") && !shown.contains("-->"), "step {step}: {shown}");
            assert_eq!(shown.trim_end(), "Trois hôtels :\n- A, 95 €\n- B, 120 €\n- C, 140 €");
        }
    }

    #[test]
    fn other_notes_and_comparisons_pass_and_a_mark_never_closed_is_spoken() {
        for text in ["a < b et <!--bip:end-->", "<!--bip:renamed bip Léon-->", "<!-- autre -->", "x <", "<!--bip:sa"] {
            assert_eq!(split(text), (text.to_string(), None), "{text}");
            assert_eq!(streamed(text, 1), (text.to_string(), None), "{text}");
        }
        assert_eq!(split("Voilà.\n<!--bip:say La suite"), ("Voilà.".to_string(), Some("La suite".to_string())));
        // its close a hyphen short, at the end of the reply (DeepSeek, 23/12): not read aloud
        assert_eq!(split("Voilà.\n<!--bip:say La suite.>"), ("Voilà.".to_string(), Some("La suite.".to_string())));
        assert_eq!(streamed("Voilà.\n<!-- bip:say\nDeux\nlignes -->\nFin", 2).1, Some("Deux lignes".to_string()));
        // an empty mark (GLM, 10/11): what follows it is the spoken version
        let glm = "| a | b |\n\n<!--bip:say-->\nTu as quatre hôtels.\nLe moins cher : 95 euros.";
        let spoken = Some("Tu as quatre hôtels. Le moins cher : 95 euros.".to_string());
        assert_eq!(split(glm), ("| a | b |".to_string(), spoken.clone()));
        for step in [1, 2, 5] {
            assert_eq!(streamed(glm, step).1, spoken, "step {step}");
            assert_eq!(streamed(glm, step).0.trim_end(), "| a | b |");
        }
        assert_eq!(strip("Ok <!--bip:say un--> et <!--bip:say deux-->"), "Ok  et");
        assert_eq!(split("Ok <!--bip:say un--> et <!--bip:say deux-->").1.as_deref(), Some("un deux"));
    }

    /// Alex 05/12 08:00 (iPhone): an agent's first bubble showed, raw, its spoken version in a form the soul never
    /// taught (no `<!--`, an XML-like close). Every form models write leaves the text, whatever the cuts.
    #[test]
    fn the_forms_models_write_leave_the_text_whatever_the_cuts() {
        let written = "Voici la liste :\n- A\n- B";
        for mark in [
            "<bip:say>Deux choses, A et B.</bip:say>",
            "bip:sayDeux choses, A et B.</bip:say>",
            "  Bip:Say: Deux choses, A et B.</bip:say >",
            "<!--bip:say Deux choses, A et B.</bip:say>",
            "<!--bip:say Deux choses, A et B.</bip:say>-->",
            "<!-- bip:say Deux choses, A et B. -->",
            "<!--BIP:SAY Deux choses, A et B.-->",
            "<BIP:SAY>Deux choses,\nA et B.</BIP:SAY>",
            "<!--bip:sayDeux choses, A et B.-->",
            "<!--bip:say Deux choses, A et B.—>",
            "<!--bip:say Deux choses, A et B.--->",
        ] {
            let reply = format!("{written}\n{mark}");
            let spoken = Some("Deux choses, A et B.".to_string());
            assert_eq!(split(&reply), (written.to_string(), spoken.clone()), "{mark}");
            for step in [1, 2, 3, 5, 7, 64] {
                let (shown, said) = streamed(&reply, step);
                assert_eq!((shown.trim_end(), said.clone()), (written, spoken.clone()), "{mark}, step {step}");
            }
            // words after the mark stay
            let more = format!("{written}\n{mark}\nLa suite.");
            assert_eq!(split(&more).0.replace("\n\n", "\n"), format!("{written}\nLa suite."), "{mark}");
            for step in [1, 3, 64] {
                assert_eq!(streamed(&more, step).0.replace("\n\n", "\n"), format!("{written}\nLa suite."), "{mark}");
            }
        }
    }

    /// The reply of 05/12 was only its spoken version: its words are the message, shown and spoken. The same for the
    /// note as the soul teaches it (alone, it left an empty message), an empty mark before the words, a mark never
    /// closed, and one after another note of the app's.
    #[test]
    fn a_message_that_is_only_its_spoken_version_shows_its_words() {
        let sentence = "Je regarde la vidéo et je vous prépare la transcription, le résumé et la vérification des \
chiffres — cela me prend quelques minutes.";
        for reply in [
            format!("bip:say{sentence}</bip:say>"),
            format!("<!--bip:say {sentence}-->"),
            format!("\n<bip:say>\n{sentence}\n</bip:say>\n"),
            format!("<!--bip:say-->\n{sentence}"),
            format!("bip:say {sentence}"),
        ] {
            assert_eq!(split(&reply), (sentence.to_string(), Some(sentence.to_string())), "{reply}");
            for step in [1, 2, 3, 5, 7, 64, 400] {
                let (shown, said) = streamed(&reply, step);
                assert_eq!((shown.trim(), said.as_deref()), (sentence, Some(sentence)), "{reply}, step {step}");
            }
        }
        let renamed = "<!--bip:renamed bip Léon-->\n<!--bip:say Je m'appelle Léon.-->";
        assert_eq!(
            split(renamed),
            ("<!--bip:renamed bip Léon-->\nJe m'appelle Léon.".to_string(), Some("Je m'appelle Léon.".into()))
        );
        // its lines kept as written in the text, on one line in the spoken version
        assert_eq!(split("<!--bip:say Une.\nDeux.-->"), ("Une.\nDeux.".to_string(), Some("Une. Deux.".into())));
        // a file of the reply is its own: the mark stays out
        assert_eq!(split("MEDIA:/p/x.png\n<!--bip:say La photo.-->").0, "MEDIA:/p/x.png");
    }

    /// A run's messages (a call between them, media.rs): each its own. The first, only its spoken version, gives its
    /// words at the cut; the next starts at a line's start, without the first's spoken version.
    #[test]
    fn a_call_ends_the_message_before_it() {
        let mut filter = SayFilter::default();
        assert_eq!(filter.feed("bip:sayJe regarde.</bi"), "");
        assert_eq!(filter.feed("p:say>"), "");
        assert_eq!(filter.cut(), "Je regarde.");
        assert_eq!(filter.spoken(), None, "the next message's own");
        let mut shown = filter.feed("bip:sayC'est lancé.</bip:say>");
        shown.push_str(&filter.finish());
        assert_eq!((shown.as_str(), filter.spoken().as_deref()), ("C'est lancé.", Some("C'est lancé.")));
        // a message with words: nothing more at the cut, its spoken version gone with it
        let mut filter = SayFilter::default();
        assert_eq!(filter.feed("Liste :\n- a\n<!--bip:say Une chose.-->"), "Liste :\n- a\n");
        assert_eq!(filter.cut(), "");
        assert_eq!(filter.feed("Ok."), "Ok.");
        assert_eq!((filter.finish(), filter.spoken()), (String::new(), None));
        // what was held back as a maybe-mark goes out at the cut, never into the next message
        let mut filter = SayFilter::default();
        assert_eq!(filter.feed("Voilà\nbi"), "Voilà\n");
        assert_eq!(filter.cut(), "bi");
    }

    /// « bip:say » in a sentence, in code, or a line that only starts like it: never a mark.
    #[test]
    fn bip_say_in_prose_and_code_stays() {
        for text in [
            "Le mot bip:say ne sert à rien ici.",
            "Écris `bip:say` puis ta phrase.",
            "```\nbip:say bonjour\n```",
            "Exemple :\n~~~\nbip:say x</bip:say>\n~~~\nFin.",
            "Voir <b>gras</b>, a<b et <p>bip</p>",
            "Le bipeur\nbips\nbip:",
            "  bonjour\n\tbip bip",
            "B",
        ] {
            assert_eq!(split(text), (text.to_string(), None), "{text}");
            for step in [1, 2, 3, 64] {
                assert_eq!(streamed(text, step), (text.to_string(), None), "{text}, step {step}");
            }
        }
        assert!(has_mark("x BIP:Say y") && !has_mark("bip:sa y"));
    }

    /// Review of 05/12: a text that names the mark (in inline code or a code block) keeps its words, and a
    /// `<bip:say>` mark closes on `</bip:say>` only.
    #[test]
    fn a_quoted_mark_stays_and_a_tag_closes_on_its_tag() {
        for text in [
            "La marque `<bip:say>` n'est pas la bonne. Voici la suite : tout va bien.",
            "J'utilise `<!--bip:say` pour la voix. La suite reste.",
            "Exemple :\n```html\n<bip:say>Bonjour</bip:say>\n```\nFin.",
        ] {
            assert_eq!(split(text), (text.to_string(), None), "{text}");
            for step in [1, 3, 64] {
                assert_eq!(streamed(text, step), (text.to_string(), None), "{text}, step {step}");
            }
        }
        let reply = "Texte.\n<bip:say>A --> B</bip:say>";
        assert_eq!(split(reply), ("Texte.".to_string(), Some("A --> B".to_string())));
        assert_eq!(streamed(reply, 1).1.as_deref(), Some("A --> B"));
    }

    /// What may be cut for good (jobs.rs `repair_reports`): every mark closed, or only the soul's own note left open.
    #[test]
    fn only_closed_marks_or_the_souls_note_are_settled() {
        let settled = ["Voilà.\n<bip:say>Deux.</bip:say>", "Voilà.\n<!--bip:say La suite", "Ok <!--bip:say-->\nDit."];
        for text in settled.into_iter().chain(["Rien."]) {
            assert!(closed(text), "{text}");
        }
        for text in [
            "Unfinished <tool_call>",
            "La marque <bip:say> n'est pas la bonne. Voici la suite.",
            "Le nom :\nbip:say est la marque.\nLa suite reste.",
            "Voilà <!--bip:sayX la suite",
            "Voilà <!--BIP:SAY la suite",
        ] {
            assert!(!closed(text), "{text}");
        }
    }

    #[test]
    fn lists_become_spoken_structure() {
        assert_eq!(
            structure("Pour demain :\n- Lait\n- Œufs\n- Pain", "fr"),
            "Pour demain :\n\nD'abord, Lait.\n\nEnsuite, Œufs.\n\nEnfin, Pain."
        );
        assert_eq!(structure("1. Call\n2. Pay", "en"), "First, Call.\n\nThen, Pay.");
        let eight = (1..=8).map(|n| format!("- item{n}")).collect::<Vec<_>>().join("\n");
        let said = structure(&eight, "fr");
        assert!(said.starts_with("Il y a 8 points.\nPremièrement, item1.\n\nDeuxièmement, item2."), "{said}");
        assert!(said.ends_with("Huitièmement, item8."));
        let said = structure("- Hôtel A\n  - terrasse\n- Hôtel B", "fr");
        assert_eq!(said, "D'abord, Hôtel A, terrasse.\n\nEnsuite, Hôtel B.");
        // one item alone (a call's sentence) and plain text: unchanged
        assert_eq!(structure("- Hôtel A", "fr"), "- Hôtel A");
        assert_eq!(structure("Bonjour, ça va ?", "fr"), "Bonjour, ça va ?");
        assert!(structure("- uno\n- dos\n- tres\n- cuatro", "es").starts_with("Hay 4 puntos.\nPrimero, uno."));
        assert!(structure("- a\n- b\n- c\n- d", "de").contains("Viertens, d."));
    }

    #[test]
    fn tables_code_links_and_headings() {
        let table = "| Hôtel | Prix |\n|---|---:|\n| Ibis | 95 € |\n| Mercure | 120 € |\n| Novotel | 140 € |";
        assert_eq!(
            structure(table, "fr"),
            "Un tableau de 3 lignes.\nPremière ligne : Hôtel : Ibis, Prix : 95 €.\nLe détail est dans le message."
        );
        assert_eq!(
            structure("Voilà :\n```sh\nls -la\n```", "en"),
            "Voilà :\n\nThere is a piece of code in the message."
        );
        assert_eq!(structure("```", "fr"), "```", "a lone fence (a call's sentence): left to the speech rules");
        assert_eq!(
            structure("Lis [cet article](https://a.b/c) et https://x.y/z ou www.w.fr", "fr"),
            "Lis cet article et ou\n\nLes liens sont dans le message."
        );
        assert_eq!(structure("## Mardi\nPiscine", "fr"), "Mardi :\nPiscine");
        assert_eq!(structure("**Budget :**\n420 €", "fr"), "Budget :\n420 €");
    }

    /// Review of 23/12, from real replies: a close written twice, a tag or a sign after it, one with a hyphen missing.
    #[test]
    fn nothing_of_the_mark_is_left_on_screen_and_an_arrow_never_ends_it() {
        for end in ["-->", "--></bip:say>", "--><!--/bip:say-->", "--></parameter>\n</invoke>", "-->)", "-->>", "-->\\", "-->\\n", "-->\n```", "-->.",
                    "--", "-- >", "—>", "->", ">", "</bip:say>-->", "—>\n", "-->\n-->"] {
            let reply = format!("Six trains.\n<!--bip:say Lyon –> Paris -> Lille, dès 29 euros.{end}");
            let said = Some("Lyon –> Paris -> Lille, dès 29 euros.".to_string());
            assert_eq!(split(&reply), ("Six trains.".to_string(), said.clone()), "{end:?}");
            let mut filter = SayFilter::default();
            let shown: String = reply.chars().map(|c| filter.feed(&c.to_string())).collect::<String>() + &filter.finish();
            assert_eq!((shown.trim_end(), filter.spoken()), ("Six trains.", said), "{end:?}, letter by letter");
        }
        // words after it are shown, with what comes with them
        for end in ["-->", "--></bip:say>", "—>"] {
            let reply = format!("Un.\n<!--bip:say Deux.{end}\n\n**Tu veux** un rappel ?");
            assert_eq!(split(&reply), ("Un.\n\n\n**Tu veux** un rappel ?".to_string(), Some("Deux.".to_string())), "{end:?}");
        }
    }

    #[test]
    fn the_rules_are_short_and_in_the_agents_language() {
        for lang in ["fr", "en", "de", "es"] {
            let rule = radio_rule(lang, true);
            assert!(rule.contains("after_call") && rule.len() < 900, "{lang}: {}", rule.len());
            assert!(!radio_rule(lang, false).contains("after_call"));
            // never the mark's name in a note: the Spark then echoed the whole note (bench 10/11)
            assert!(!radio_rule(lang, true).contains("bip:") && !voice_note(lang).contains("bip:say"));
            let note = voice_note(lang);
            assert!(note.starts_with("<!--bip:voice\n") && note.ends_with("\n-->") && note.matches("-->").count() == 1);
        }
        assert!(radio_rule("fr", true).contains("« environ 420 euros »"));
        assert!(radio_rule("de", true).contains("« etwa 420 Euro »"));
        assert!(SAY_RULE.contains("<!--bip:say") && SAY_RULE.len() < 420, "{}", SAY_RULE.len());
        // the reminder names the mark, in one closed note that no reader takes for a spoken version
        assert!(REMINDER.contains(NAME) && split(REMINDER) == (REMINDER.to_string(), None));
        assert!(REMINDER.ends_with("-->") && REMINDER.matches("-->").count() == 1);
        assert!(REMINDER.len() < 160 && crate::threads::timeline::NOTES.replace_all(REMINDER, "").is_empty());
    }
}
