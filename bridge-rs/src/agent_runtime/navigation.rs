//! Per-turn browser hints. Keep page results intact so later reads reuse the cached prefix.
use std::collections::HashMap;

use super::state_db::StoredMessage;
use crate::browser_mcp::{NAVIGATE_READABLE_CHARS, NO_TEXT_YET, SUMMARY_CLIPPED};
use serde_json::Value;

const SHORT_HISTORY_TOKENS: usize = 10_000;

/// Use the runtime's three-byte estimate for the original history. A large
/// conversation already has a cached prefix that a different tool list would invalidate.
pub(super) fn short_history(history: &[StoredMessage]) -> bool {
    let mut bytes = 0;
    for m in history {
        bytes += m.api_content.as_ref().or(m.content.as_ref()).map_or(0, String::len)
            + m.reasoning.as_ref().map_or(0, String::len)
            + m.tool_calls.as_ref().map_or(0, |calls| calls.to_string().len());
        if bytes.div_ceil(3) >= SHORT_HISTORY_TOKENS {
            return false;
        }
    }
    true
}

/// A browser reading as the runtime frames it, straight from its tool or through `tool_call`.
const PAGE: &str = "<untrusted_tool_result source=\"mcp__stealth__";
/// What stays of a page reading once its turn is over (bytes, its frame's opening included): about 600 tokens, which
/// half the pages fit in. Less saves little more, and the person's next question then opens the page again.
const PAGE_KEPT: usize = 2_500;
/// The last pages of a turn, kept whole: the two offers compared, a booking's summary behind its thank-you page.
const PAGES_WHOLE: usize = 2;
const PAGE_CUT: &str = "[The rest of this page is left out here: open it again with the browser if you need it.]\n</untrusted_tool_result>";

/// Where one model browses and another answers, each reads the prompt from a cache of its own, and only when the whole
/// earlier request is the start of the new one. The pages one of them read are new to the other, at the full price, and
/// stay in every later call. So once their turn is over they are replayed short. The last [`PAGES_WHOLE`] of a turn stay:
/// what the person asks next, and a purchase going on, are about them. `words`, this turn's: when they only go on with
/// the turn before ([`goes_on`]), it isn't over and all its pages stay. The words of both sides, the calls with their
/// addresses and the short results (a click, a form, a refusal) are never touched, nor what is stored. Each row gives
/// the same text at every turn: the prompt's cached start doesn't move. What was cut is returned, for an address that
/// no longer opens ([`lost`]).
pub(super) fn shorten_pages(history: &mut [StoredMessage], words: &str) -> Vec<PastPage> {
    let mut cut = HashMap::new();
    // read from the end: the first pages met in a turn are its last
    let mut whole = if goes_on(words) { usize::MAX } else { PAGES_WHOLE };
    for (i, row) in history.iter_mut().enumerate().rev() {
        if row.role == "user" && !goes_on(row.content.as_deref().unwrap_or_default()) {
            whole = PAGES_WHOLE;
        }
        let Some(page) = row.api_content.as_deref().or(row.content.as_deref())
            .filter(|text| row.role == "tool" && text.starts_with(PAGE) && text.len() > PAGE_KEPT + PAGE_CUT.len()) else { continue };
        if whole > 0 {
            whole -= 1;
        } else {
            let short = format!("{}\n{PAGE_CUT}", &page[..page.floor_char_boundary(PAGE_KEPT)]);
            let whole = row.content.replace(short);
            cut.extend(row.api_content.take().or(whole).map(|text| (i, text)));
        }
    }
    past_pages(history, cut)
}

/// A page the agent read in this conversation, that this request holds cut short.
pub(super) struct PastPage {
    /// The address it had, then the one asked for when it was another (a short link, a redirection).
    addresses: Vec<String>,
    pub(super) at: f64,
    /// What the agent read, in its untrusted frame.
    pub(super) text: String,
}

/// Between a page that no longer opens and what it said ([`PastPage::given_back`]).
pub(crate) const NO_LONGER: &str = "[This address no longer opens the page you read on ";

/// The pages `cut`, each address with its last full reading. Not those the request still holds whole elsewhere.
fn past_pages(history: &[StoredMessage], mut cut: HashMap<usize, String>) -> Vec<PastPage> {
    let mut pages: Vec<PastPage> = Vec::new();
    if cut.is_empty() {
        return pages;
    }
    let mut calls = HashMap::new();
    let mut opened = (String::new(), String::new());
    for (i, row) in history.iter().enumerate() {
        for call in row.tool_calls.as_ref().and_then(Value::as_array).into_iter().flatten() {
            let f = &call["function"];
            if let (Some(id), Some((url, _))) = (call["id"].as_str(),
                asked(f["name"].as_str().unwrap_or_default(), f["arguments"].as_str().unwrap_or_default()))
            {
                calls.insert(id, url);
            }
        }
        let full = cut.remove(&i);
        let whole = full.is_none();
        let Some(text) = full.or_else(|| row.api_content.clone().or(row.content.clone())).filter(|_| row.role == "tool") else { continue };
        let asked = row.tool_call_id.as_deref().and_then(|id| calls.get(id));
        let Some(at) = address(&text).map(plain).or_else(|| asked.cloned()) else { continue };
        if let Some(asked) = asked {
            opened = (asked.clone(), at.clone());
        }
        if text.contains(NO_LONGER) {
            // given back already: the request holds it, unless that is cut too
            pages.retain(|p| !(whole && p.addresses.iter().any(|a| *a == at || Some(a) == asked)));
        } else if text.len() > PAGE_KEPT + PAGE_CUT.len()
            && !(text.contains(SUMMARY_CLIPPED) && pages.iter().any(|p| p.addresses[0] == at))
        {
            pages.retain(|p| p.addresses[0] != at);
            if !whole {
                let mut addresses = vec![at];
                if opened.1 == addresses[0] && opened.0 != opened.1 {
                    addresses.push(opened.0.clone());
                }
                pages.push(PastPage { addresses, at: row.timestamp, text });
            }
        }
    }
    pages
}

/// The page `tool` asked for, when it was read before and no longer opens: the call failed or was refused, or another
/// page came (an error, a sign-in, an empty basket). Each is given once a turn: the request holds it from then on.
pub(super) fn lost(pages: &mut Vec<PastPage>, tool: &str, args: &str, output: &str, failed: bool) -> Option<PastPage> {
    // (a click in the same call may have left the page, or been refused on it: that says nothing of the address)
    let (url, _) = asked(tool, args).filter(|(_, alone)| *alone && !pages.is_empty())?;
    let i = pages.iter().position(|p| p.addresses[0] == url)
        .or_else(|| pages.iter().rposition(|p| p.addresses.contains(&url)))?;
    (failed || !pages[i].opens_in(output)).then(|| pages.remove(i))
}

impl PastPage {
    /// `output`, then this page as it was read `when`. `text`: this page's, today's secrets hidden.
    pub(super) fn given_back(output: &str, when: &str, text: &str) -> String {
        format!("{output}\n{NO_LONGER}{when}. What it said then (if you use it, tell your person the page no longer opens):]\n{text}")
    }

    /// Whether `output` (often its first 800 characters only) still shows this page, compared by its letters: a basket,
    /// a search or a parcel whose figures changed opens, and its old price must not come back beside the new one. It
    /// does with half the sentences this page opened with, or with its title over at least half as much text.
    fn opens_in(&self, output: &str) -> bool {
        let (Some((title, was)), Some((new_title, now))) = (shown(&self.text), shown(output)) else { return true };
        let letters = |text: &str| text.chars().filter(|c| c.is_alphabetic()).collect::<String>();
        let (mut from, mut sentences, mut found, new) = (0, 0, 0, letters(now));
        for line in was.lines() {
            if from > 600 {
                break;
            }
            let size = line.chars().count();
            from += size;
            if size >= 40 {
                sentences += 1;
                found += usize::from(new.contains(&letters(&line.chars().take(200).collect::<String>())));
            }
        }
        now.starts_with(NO_TEXT_YET) || sentences > 0 && found * 2 >= sentences
            || letters(title) == letters(new_title) && now.len() * 2 >= was.len().min(NAVIGATE_READABLE_CHARS)
    }
}

/// The address `navigate` is asked for, and whether the call does nothing else on the page.
fn asked(tool: &str, args: &str) -> Option<(String, bool)> {
    if super::effective_tool_name(tool, args) != "mcp__stealth__navigate" {
        return None;
    }
    let outer = super::parse_args_map(args);
    let args = if tool == "tool_call" { outer.get("arguments")?.as_object()? } else { &outer };
    let alone = crate::browser_mcp::parse_then_click(args).is_none()
        && ["then_click", "actions"].iter().all(|more| args.get(*more).and_then(Value::as_array).is_none_or(Vec::is_empty));
    Some((plain(args.get("url")?.as_str()?), alone))
}

/// The title and the words of the page a reading shows, without its links and controls.
fn shown(text: &str) -> Option<(&str, &str)> {
    let (head, words) = text.split_once(&format!("\n{}\n\n", address(text)?))?;
    let end = ["\n\nLinks and buttons: ", "\nCurrent controls (page data):"].iter().filter_map(|mark| words.find(mark)).min();
    Some((head.lines().last().unwrap_or_default(), &words[..end.unwrap_or(words.len())]))
}

/// The address of the page a reading shows: its line under the title, then an empty one (browser_mcp.rs `readable_text`).
fn address(text: &str) -> Option<&str> {
    if !["navigate\"", "get_page_content\""].iter().any(|tool| text.strip_prefix(PAGE).is_some_and(|t| t.starts_with(tool))) {
        return None;
    }
    let lines: Vec<&str> = text.lines().take(12).collect();
    lines.windows(2).find(|l| l[0].starts_with("http") && l[1].is_empty()).map(|l| l[0])
}

/// An address as compared: without what a site adds or drops by itself.
fn plain(url: &str) -> String {
    let url = url.trim();
    let url = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url);
    url.strip_prefix("www.").unwrap_or(url).trim_end_matches('/').to_owned()
}

/// Whether a user row only goes on with the turn before it: words added while it worked, the turn started again with new
/// words, or the bridge's own row (a card answered later, a promise to keep).
fn goes_on(words: &str) -> bool {
    use crate::threads::timeline::{person_text, STEER_OPEN};
    words.starts_with(STEER_OPEN) || crate::turn_restart::restarted(words) || person_text(words).is_none()
}

pub(super) fn starts_browsing(words: &str, history: &[StoredMessage]) -> bool {
    let words = words.split("<!--bip:task-rules").next().unwrap_or_default();
    if crate::browsers::wants_browser(words) {
        return true;
    }
    let lower = words.to_lowercase();
    lower.split(|c: char| !c.is_alphabetic()).any(|s| matches!(s, "link" | "links" | "lien" | "liens" | "url" | "urls"))
        && (lower.contains("https://")
            || lower.contains("http://")
            || history.iter().rev().take_while(|m| m.role != "user").any(|m| {
                m.role == "tool" && m.tool_name.as_deref().is_some_and(|name| name.starts_with("mcp__stealth__"))
            }))
}

/// Reasoning follows actual gestures. Skip a whole bookkeeping batch, including
/// the assistant row between it and the preceding tools, but never a new user turn.
pub(super) fn browser_step(current: &[Value], initial: bool) -> bool {
    for m in current.iter().rev() {
        match m["role"].as_str() {
            Some("assistant") if m["tool_calls"].is_array() => continue,
            Some("tool") => {
                let name = m["name"].as_str().unwrap_or_default();
                if matches!(name, "todo_list" | "tool_search" | "tool_describe") {
                    continue;
                }
                return name.starts_with("mcp__stealth__")
                    || (name == "tool_call"
                        && m["content"]
                            .as_str()
                            .is_some_and(|s| s.starts_with("<untrusted_tool_result source=\"mcp__stealth__")));
            }
            _ => return false,
        }
    }
    initial
}

pub(super) fn step_reasoning<'a>(
    browsing: &mut bool, step: bool, options: Option<&'a Value>, base: Option<&'a Value>,
) -> Option<&'a Value> {
    *browsing |= step;
    if *browsing { options.and_then(|o| o.get("browser_reasoning")).or(base) } else { base }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(role: &str, content: String) -> StoredMessage {
        StoredMessage {
            id: 0, session_id: String::new(), role: role.into(), content: Some(content), api_content: None,
            tool_call_id: None, tool_calls: None, tool_name: None, timestamp: 0.0, finish_reason: None, reasoning: None,
            active: true, compacted: false, is_summary: false, display_kind: None, message_uid: None,
        }
    }

    const NAVIGATE: &str = "mcp__stealth__navigate";
    const FROM: &str = "http://www.fete.example";

    fn read(tool: &str, title: &str, url: &str, body: &str) -> String {
        super::super::wrap_untrusted_tool_result(&format!("mcp__stealth__{tool}"), &format!("{title}\n{url}\n\n{body}"))
    }

    fn body(of: &str) -> String {
        (0..40).map(|i| format!("{of}, phrase {i} : la grande halle est chauffée et les portes ouvrent tôt.\n\n")).collect::<String>() + of + " FIN"
    }

    /// The agent opens `asked`, lands on `shown`, reads it whole.
    fn visit(id: &str, asked: &str, shown: &str, of: &str) -> Vec<StoredMessage> {
        let mut call = row("assistant", String::new());
        call.tool_calls = Some(json!([{"id":id,"type":"function","function":{"name":NAVIGATE,"arguments":json!({"url":asked}).to_string()}}]));
        let mut summary = row("tool", read("navigate", of, shown, "Un court résumé."));
        summary.tool_call_id = Some(id.into());
        let mut whole = row("tool", read("get_page_content", of, shown, &body(of)));
        whole.timestamp = 7.0;
        vec![call, summary, whole]
    }

    /// Three pages read in a turn that is over: the first is cut, the last two stay whole.
    fn browsed() -> Vec<StoredMessage> {
        [vec![row("user", "Ouvre ces pages".into())],
         visit("a", &format!("{FROM}/b"), &format!("{FROM}/billet"), "Billet"),
         visit("b", &format!("{FROM}/parking"), &format!("{FROM}/parking"), "Parking"),
         visit("c", &format!("{FROM}/table"), &format!("{FROM}/table"), "Table")].concat()
    }

    #[test]
    fn a_page_that_no_longer_opens_gives_back_what_was_read() {
        let lost_after = |mut history: Vec<StoredMessage>, args: Value, output: &str, failed: bool| {
            let mut pages = shorten_pages(&mut history, "Et le code ?");
            let page = lost(&mut pages, NAVIGATE, &args.to_string(), output, failed);
            assert!(page.is_none() || lost(&mut pages, NAVIGATE, &args.to_string(), output, failed).is_none(), "once a turn");
            page.map(|p| p.text)
        };
        let billet = format!("{FROM}/billet");
        let was = read("get_page_content", "Billet", &billet, &body("Billet"));
        let gone = read("navigate", "Page introuvable", &billet, "Erreur 404\n\nCette page n'existe plus.");
        let login = read("navigate", "Connexion", &format!("{FROM}/login"), &body("Identifie-toi"));
        let emptied = read("navigate", "Billet", &billet, "Ton panier est vide.");
        let refused = super::super::wrap_untrusted_tool_result(NAVIGATE, "Not done in time: the page didn't load.");
        let (refused, unread) = (&refused, super::super::wrap_untrusted_tool_result(NAVIGATE, "{\"success\": true}"));
        let same = read("navigate", "Billet", &billet, &format!("{}\n{SUMMARY_CLIPPED}", body("Billet").chars().take(800).collect::<String>()));
        for output in [&gone, &login, &emptied, refused] {
            for url in [billet.clone(), format!("{FROM}/b"), "https://fete.example/billet/".into()] {
                let args = json!({"url":url,"then_click":"","actions":[]});
                assert_eq!(lost_after(browsed(), args, output, output == refused).as_ref(), Some(&was), "{url} {output}");
            }
        }
        // it opens (or nobody knows), another address, a page the request holds whole, or a click in the same call: nothing
        for (url, more, output) in [(&billet, "", &same), (&billet, "", &unread), (&format!("{FROM}/autre"), "", &gone), (&format!("{FROM}/parking"), "", &gone),
                                    (&billet, "Payer", &gone)] {
            assert_eq!(lost_after(browsed(), json!({"url":url,"then_click":more}), output, false), None, "{url} {more}");
        }
        // the click refused on the page (a card, a password): the page did open
        for more in [json!("Payer"), json!(["Payer"])] {
            assert_eq!(lost_after(browsed(), json!({"url":billet,"then_click":more}), refused, true), None);
        }
        let wrapped = json!({"name":NAVIGATE,"arguments":{"url":billet}}).to_string();
        let mut pages = shorten_pages(&mut browsed(), "Et le code ?");
        assert!(lost(&mut pages, "mcp__stealth__get_page_content", "{}", &gone, false).is_none());
        let page = lost(&mut pages, "tool_call", &wrapped, &gone, false).unwrap();
        assert_eq!((page.at, page.text.as_str()), (7.0, was.as_str()));

        // erased after 30 days: nothing left to give
        let mut old = browsed();
        old[3].content = Some(crate::old_results::GONE.into());
        assert_eq!(lost_after(old, json!({"url":billet}), &gone, false), None);

        // given back in an earlier turn: held whole while it is one of the last pages, then given again, as first read
        for came in [&gone, &login] {
            let mut answer = visit("d", &billet, &billet, "x");
            answer.truncate(2);
            answer[1].content = Some(PastPage::given_back(came, "mardi", &was));
            let again = [browsed(), vec![row("user", "Le code ?".into())], answer].concat();
            assert_eq!(lost_after(again.clone(), json!({"url":billet}), came, false), None);
            let later = [again, visit("e", "http://a.example", "http://a.example/", "A"), visit("f", "http://b.example", "http://b.example/", "B")].concat();
            assert_eq!(lost_after(later, json!({"url":billet}), came, false).as_ref(), Some(&was));
        }
    }

    /// A page whose figures or words changed still opens: its old price never comes back beside the new one.
    #[test]
    fn a_page_that_changed_gives_nothing_back() {
        let url = format!("{FROM}/panier");
        let links = format!("\n\nLinks and buttons: {}", "Continuer mes achats -> http://www.fete.example/boutique | ".repeat(60));
        let clip = |text: &str| format!("{}\n{SUMMARY_CLIPPED}", text.chars().take(1000).collect::<String>());
        let basket = |lamp: &str, total: &str| format!("Panier\n\nArticle Quantité Prix\nLampe de chevet en chêne clair, ampoule comprise 1 {lamp} €\n\
            Tapis rond en laine tissée, 120 cm, bleu nuit 1 {total} €\n\nTotal de la commande, livraison comprise : {total} €\n\nCommander");
        let parcel = |at: &str| format!("Suivi\n\nTon colis {at}\n\nNuméro 5817, 2 articles");
        let news = |of: &str| (0..30).map(|i| format!("{of} numéro {i} de la une, avec quelques mots de plus pour la phrase\n\n")).collect::<String>();
        let many = "Des avis de clients sur cette page, et bien d'autres choses encore à lire.\n\n".repeat(30);
        for (what, was, now) in [
            ("basket", basket("39,90", "128,40") + &links, basket("1 049,90", "1 138,40")),
            ("long basket", basket("39,90", "128,40") + &many, clip(&(basket("44,90", "133,40") + &many))),
            ("parcel", parcel("est en route, livraison prévue demain avant midi") + &links, parcel("a été remis à ta voisine du premier étage ce matin")),
            ("news", news("Titre du matin"), clip(&news("Tout autre chose le soir"))),
            ("loading", basket("39,90", "128,40") + &links, NO_TEXT_YET.to_owned()),
        ] {
            let mut history = browsed();
            history[1].tool_calls = Some(json!([{"id":"a","type":"function","function":{"name":NAVIGATE,"arguments":json!({"url":url}).to_string()}}]));
            history[2].content = Some(read("navigate", "Mon panier (2)", &url, "Un court résumé."));
            history[3].content = Some(read("get_page_content", "Mon panier (2)", &url, &was));
            let args = json!({"url":url,"then_click":""}).to_string();
            let mut pages = shorten_pages(&mut history, "Et maintenant, combien ?");
            assert!(pages.iter().any(|p| p.addresses[0] == plain(&url)), "{what}: cut");
            let output = read("navigate", "Mon panier (3)", &url, &format!("{now}\nCurrent controls (page data):\nPage: Mon panier (3) | {url}"));
            assert!(lost(&mut pages, NAVIGATE, &args, &output, false).is_none(), "{what}");
            let emptied = read("navigate", "Mon panier (0)", &url, "Panier\n\nTon panier est vide.\n\nLinks and buttons: Continuer mes achats");
            assert!(lost(&mut pages, NAVIGATE, &args, &emptied, false).is_some(), "{what}: emptied");
        }
    }

    #[test]
    fn only_the_pages_of_past_turns_are_cut_the_same_way_each_time() {
        let page = |n: usize| row("tool", format!("{PAGE}navigate\">\n{}{n}\n</untrusted_tool_result>", "é".repeat(2000)));
        let turn = |from: usize| vec![
            row("user", "Un hôtel, 90 € au plus, ne paie pas".into()), page(from),
            // words added while it worked: the same turn
            row("user", format!("{} — x]\nprès de la gare", crate::threads::timeline::STEER_OPEN)), page(from + 1), page(from + 2),
            row("tool", format!("{PAGE}click_element\">\nDone\n</untrusted_tool_result>")),
            row("tool", "un fichier ".repeat(500)), row("assistant", "Trouvé.".into()),
        ];
        let words = |rows: &[StoredMessage]| rows.iter().map(|r| r.content.clone().unwrap()).collect::<Vec<_>>();
        let (first, mut one) = (turn(1), turn(1));
        for going_on in ["<!--bip:card\nNot from the person: they answered\n-->", crate::turn_restart::NOTE, crate::go_on::MARK] {
            shorten_pages(&mut one, &format!("<!--bip:now 9 h-->\n{going_on}"));
            assert_eq!(words(&first), words(&one), "{going_on}");
        }
        shorten_pages(&mut one, "Et le parking ?");
        for (i, (before, after)) in words(&first).iter().zip(words(&one)).enumerate() {
            if i == 1 {
                assert!(after.len() < PAGE_KEPT + 200 && after.ends_with(PAGE_CUT) && before.starts_with(&after[..PAGE_KEPT - 2]));
            } else {
                assert_eq!(*before, after, "row {i}");
            }
        }
        let mut two = [turn(1), turn(3)].concat();
        shorten_pages(&mut two, "Merci");
        assert_eq!(words(&two)[..one.len()], words(&one)[..]);
    }

    #[test]
    fn browser_reasoning_survives_other_tools_until_the_end_of_the_run() {
        let opts = json!({"browser_reasoning":{"effort":"high"}});
        let base = json!({"enabled":false});
        let mut active = false;
        for (step, expected) in [(false, &base), (true, &opts["browser_reasoning"]), (false, &opts["browser_reasoning"])] {
            assert_eq!(step_reasoning(&mut active, step, Some(&opts), Some(&base)), Some(expected));
        }
        assert_eq!(step_reasoning(&mut active, true, None, Some(&base)), Some(&base));
    }

    #[test]
    fn bookkeeping_only_batches_keep_the_previous_browser_step() {
        let mut messages = vec![json!({"role":"tool","name":"mcp__stealth__navigate"})];
        for name in ["todo_list", "todo_list", "tool_search"] {
            messages.push(json!({"role":"assistant","tool_calls":[{"function":{"name":name}}]}));
            messages.push(json!({"role":"tool","name":name}));
            assert!(browser_step(&messages, false));
        }
        messages.push(json!({"role":"tool","name":"read_file"}));
        assert!(!browser_step(&messages, true));
    }
}
