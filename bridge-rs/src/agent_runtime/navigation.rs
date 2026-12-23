//! The browser works in tasks (Alex 23/12: « soit on commence direct par une tâche de fond, soit on n'en fait pas »): a
//! turn of a person's conversation has nothing that opens or acts on a page, it starts a task that has everything from
//! its first step. So nothing is handed over in the middle of a page, the conversation stays free, and the browser's
//! schemas cost nothing in its ordinary calls. Turns that can't start one keep their browser (`KEEPS`,
//! `jobs::browses_apart`): a routine, a watcher, a trigger, after a voice call, a group's, another agent's question.
//!
//! One model per turn, from its first call to its last: the place's `navigation_model` where the turn browses
//! (`asked`), else its main one.
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};

use super::llm::{LlmResponse, ToolCall};

pub(crate) const NAVIGATE: &str = "mcp__stealth__navigate";
pub(super) const START: &str = "mcp__bipagents__start_task";
/// The turn's option of a turn nobody can take a task's report for: it browses itself.
pub(crate) const KEEPS: &str = "bip_keeps_browser";

/// The option of a task its person asked to look something up in, and watches (jobs.rs `browses_for_them`).
pub(crate) const ATTENDED: &str = "bip_attended";

/// The servers whose tools only act on the page the agent's browser shows.
pub(super) const PAGE_SERVERS: [&str; 4] = [
    crate::tool_diet::BROWSER_SERVER, crate::card_pay::SERVER_NAME, crate::handover::SERVER_NAME, crate::link_wallet::SERVER_NAME,
];

/// A tool that opens a page or acts on the one open. The vault's contact details stay: read and kept in a conversation too.
pub(super) fn on_page(name: &str) -> bool {
    let Some((server, tool)) = name.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")) else {
        return name == "browser_vault";
    };
    PAGE_SERVERS.contains(&server)
        || (server == crate::vault_logins::SERVER_NAME
            && ![crate::vault_contacts::READ, crate::vault_contacts::SAVE].contains(&tool))
}

/// The browser's place in the prompt of a conversation's turn, instead of how to use it.
pub(super) const APART: &str = "Your browser works in background tasks only. To open a website, look something up on it, \
fill in, book, log in or buy there, call start_task with browser true: it has your browser and everything needed, your \
person watches the page live, and its result comes back here as your message. Never say you can't browse, and never go \
round it (terminal, code, delegate_task). A web search, or a link read with web_extract, stays here; when they fail or don't hold the answer, start that task: \
never answer that you couldn't check. What follows on a \
browsing task under way or just over (« et le retour ? », « take that one ») goes to it with tell_task.";

/// The answer to a browser's tool called in a conversation (an earlier version's history shows some).
pub(super) const CLOSED: &str = "Not done: your browser works in background tasks only. Call start_task with browser \
true, the whole request in instructions, the address in url if you know it, and your sentence to your person in say.";

/// A search or a page read without the browser that gave nothing: what to do instead, beside the failure (lab of 23/12:
/// « Aucun accès web configuré : impossible de vérifier les horaires », with a browser at hand).
pub(super) fn instead(tool: &str, failed: bool, answer: &str) -> Option<&'static str> {
    let nothing = failed || ["\"error\": \"", "\"status\": 4", "\"status\": 5"].iter().any(|sign| answer.contains(sign));
    (matches!(tool, "web_search" | "web_extract") && nothing)
        .then_some("[Your browser can open the site itself: start_task with browser true. Don't answer that you couldn't check.]")
}

/// Words that ask for a page of the web, the bridge's notes left out. An address in them is not always a site to open: an
/// e-mail address or a file never is, and one they only want written down, sent on or talked about stays where it is.
pub(crate) fn asked(words: &str) -> bool {
    static NOT_SITES: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!(
        r"(?i)[\w.+-]+@[\w-]+(?:\.[\w-]+)+",                       // factures@edf.fr
        r"|\b(?:v|version\s+)?\d+(?:\.\d+)+[\w.-]*",              // v2.1.app, 1.3.2
        r"|(?:^|\s)(?:~|\.{0,2})/[^\s:/][^\s]*",                  // /partage/site.com/plan
        r"|\b(?:fichier|dossier|file|folder|archivo|carpeta|bestand)\s+\S+", // le fichier sauvegarde.net
        r"|\b(?:(?:e-?)?mails?|courriels?|correos?)\s+(?:de\s|du\s|d['’]|from\s|van\s)\s*[\w-]+(?:\.[\w-]+)+", // les mails de sncf.com
        r"|\b[\w-]+(?:\.[\w-]+)*\.(?:pdf|docx?|xlsx?|csv|pptx?|txt|md|zip|jpe?g|png|heic|mp3|mp4|html?|json)\b(?:$|[^/\w])",
    )).unwrap());
    static TO_LOOK: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"(?i)\b(?:regarde|vérifie|compare|lis|résume|connecte|commande|prix|horaires?|look|check|read|sum up|log in|order|price|opening hours|mira|comprueba|compara|lee|precio|horario|kijk|controleer|vergelijk|lees|prijs|openingstijden)\b"
    ).unwrap());
    static TO_KEEP: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!(
        r"(?i)\b(?:note|noter|retiens|retenir|mémorise|enregistre|écris|rédige|rappelle|envoie|envoyer|transfère|trie|range|classe|",
        r"write|save|remember|remind|send|forward|sort|file|anota|apunta|guarda|recuerda|escribe|envía|clasifica|noteer|onthoud|bewaar|schrijf|stuur|sorteer)\b",
        r"|\b(?:ajoute|add|añade|voeg)\b.*\b(?:carnet|contacts?|favoris|liste|agenda|calendrier|notebook|bookmarks|list|calendar|contactos|favoritos|lista|contacten|favorieten|lijst)\b"
    )).unwrap());
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"«[^»]*»|“[^”]*”|"[^"]*""#).unwrap());
    let Some(said) = crate::threads::timeline::title_text(words) else { return false };
    let said = NOT_SITES.replace_all(&said, " ");
    crate::turn_thinking::browser_request(&said)
        || crate::browsers::wants_browser(&said) && (TO_LOOK.is_match(&said)
            || !TO_KEEP.is_match(&said) && crate::browsers::wants_browser(&QUOTED.replace_all(&said, " ")))
}

/// A task's first call, its address known when it started: the page is on its way before its model is asked anything.
pub(super) fn opens(url: &str) -> LlmResponse {
    let mut answer = LlmResponse::default();
    answer.finish_reason = Some("tool_calls".into());
    answer.tool_calls.push(ToolCall {
        id: format!("call_{}", uuid::Uuid::new_v4().simple()), name: NAVIGATE.into(), arguments: json!({"url": url}).to_string(),
    });
    answer
}

/// The sentence a turn ends with when all it does is give the work to a task: what it wrote beside the call, else the
/// call's own `say`.
pub(super) fn said(calls: &[ToolCall], words: &str) -> Option<String> {
    let [call] = calls else { return None };
    let (name, args) = crate::vault_line::wrapped_call(&call.name, &call.arguments);
    let tool = name.strip_prefix("mcp__bipagents__")?;
    if ![crate::jobs::START_TASK, crate::jobs::TELL_TASK].contains(&tool) {
        return None;
    }
    let args: Value = serde_json::from_str(&args).ok()?;
    let say = args["say"].as_str().map(str::trim).filter(|say| !say.is_empty())?;
    Some(Some(words.trim()).filter(|w| !w.is_empty()).unwrap_or(say).to_owned())
}

/// The call's answer says a task has the work.
pub(super) fn taken(name: &str, answer: &str) -> bool {
    crate::jobs::taken(super::tools::protected_result(name, answer).unwrap_or(answer).trim_start())
}

/// Reasoning follows actual gestures. Skip a whole bookkeeping batch, including
/// the assistant row between it and the preceding tools, but never a new user turn.
pub(super) fn browser_step(current: &[Value]) -> bool {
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
    false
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

    #[test]
    fn what_acts_on_a_page_is_told_from_the_rest() {
        for name in [NAVIGATE, "mcp__stealth__click_element", "browser_vault", "mcp__bipagents_vault__vault_login",
                     "mcp__bipagents_vault__confirm_booking", "mcp__bipagents_pay__pay_with_card",
                     "mcp__bipagents_checkout__hand_over_payment", "mcp__bipagents_link__pay_with_link"] {
            assert!(on_page(name), "{name}");
        }
        for name in [START, "web_search", "web_extract", "mcp__bipagents_vault__vault_contact_details",
                     "mcp__bipagents_vault__vault_save_contact_details", "mcp__bipagents_connectors__ask_secret"] {
            assert!(!on_page(name), "{name}");
        }
    }

    #[test]
    fn a_turn_ends_on_its_sentence_only_when_the_task_is_all_it_does() {
        let call = |name: &str, args: Value| ToolCall { id: "c".into(), name: name.into(), arguments: args.to_string() };
        let start = call(START, json!({"title":"Trains","say":" Je regarde. "}));
        assert_eq!(said(std::slice::from_ref(&start), "").as_deref(), Some("Je regarde."));
        assert_eq!(said(std::slice::from_ref(&start), "Je cherche les trains.").as_deref(), Some("Je cherche les trains."));
        let wrapped = call("tool_call", json!({"name":START,"arguments":{"title":"Trains","say":"Je regarde."}}));
        assert_eq!(said(&[wrapped], "").as_deref(), Some("Je regarde."));
        assert_eq!(said(&[start.clone(), call("web_search", json!({}))], ""), None);
        assert_eq!(said(&[call(START, json!({"title":"Trains"}))], "Je cherche."), None);
        assert_eq!(said(&[call("web_search", json!({"say":"x"}))], ""), None);
    }

    #[test]
    fn a_search_that_gives_nothing_points_to_the_browser() {
        assert!(instead("web_search", true, "searxng: HTTP 502").is_some());
        assert!(instead("web_extract", false, "{\"pages\": [{\"url\": \"https://a.fr\", \"error\": \"HTTP 403\"}]}").is_some());
        assert!(instead("web_extract", false, "{\"pages\": [{\"url\": \"https://a.fr\", \"status\": 200, \"text\": \"Ouvert\"}]}").is_none());
        assert!(instead("web_extract", false, "{\"pages\": [{\"url\": \"https://a.fr\", \"status\": 403, \"text\": \"\"}]}").is_some());
        assert!(instead("read_file", true, "no such file").is_none());
    }

    #[test]
    fn a_page_asked_for_is_read_in_the_persons_words_only() {
        for words in ["Regarde les prix sur decathlon.fr", "Trouve-moi un train Paris–Lyon samedi", "<!--bip:now 9 h-->\nOuvre le site du Louvre"] {
            assert!(asked(words), "{words}");
        }
        for words in ["Merci", "Note que j'ai payé la cantine", "Fais le point\n<!--bip:routine Never open a site-->"] {
            assert!(!asked(words), "{words}");
        }
    }

    /// Review of 23/12: « Range les mails de factures@edf.fr » became a browsing task.
    #[test]
    fn an_address_is_not_always_a_site_to_open() {
        for words in [
            "Range tous les mails de factures@edf.fr dans le dossier EDF", "Écris à contact@boutique-lea.shop pour décaler",
            "Résume les mails de sncf-connect.com", "Relis facture.pdf", "Ouvre le fichier sauvegarde.net",
            "Mets l'appli à jour en version 1.3.2", "Note l'adresse boulanger.fr dans mon carnet",
            "Ajoute https://www.marmiton.org/tarte à mes favoris", "Envoie leboncoin.fr à Chi",
            "« lea.shop » te plaît comme nom ?", "Write down ikea.com for later", "Rappelle-moi d'aller sur fnac.com demain",
        ] {
            assert!(!asked(words), "{words}");
        }
        for words in [
            "Regarde sur boulanger.fr et note le prix", "Trouve la facture sur edf.fr et envoie-la à moi@exemple.fr",
            "Résume https://www.lemonde.fr/article.html", "Les horaires sur « louvre.fr » ?", "Va sur fnac.com",
            "Quels sites vendent cette lampe ?", "Envoie-moi les prix de ikea.com", "https://www.trains.fr/",
        ] {
            assert!(asked(words), "{words}");
        }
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
            assert!(browser_step(&messages));
        }
        messages.push(json!({"role":"tool","name":"read_file"}));
        assert!(!browser_step(&messages));
    }
}
