//! Run-local guidance. Only signed domains enter an instruction. Never turn page text into a task report.
use crate::{site_memory::catalog, vault_match::site_of};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::LazyLock;

const DATES: &str = "For dates without a year, use the next occurrence today or later. Verify the dates on the results page.";

#[derive(Default)]
pub(super) struct Search {
    sources: Vec<String>,
    person: String,
    tabs: HashMap<String, String>,
    missed: HashSet<String>,
    visited: HashSet<String>,
    last_read: HashMap<String, u64>,
    hint: Option<String>,
}

impl Search {
    pub fn new(dir: &std::path::Path, text: &str, task: bool) -> Option<Self> {
        // The delegating model may have picked a site of its own in the task description.
        let request = super::state_db::strip_bip_now_prefix(text);
        let request = request.split("<!--bip:task-rules").next().unwrap_or_default();
        let person = if task {
            request
                .split_once("<!--bip:task-context")
                .and_then(|(_, context)| context.rsplit_once("\n- The person: "))
                .and_then(|(_, s)| s.lines().next())
                .unwrap_or(request)
        } else {
            request
        }
        .to_lowercase();
        let sources = catalog::sources(dir, &person)?;
        static NAMED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"https?://|\b[\w-]+\.[a-z]{2,}\b|\b(?:sur|chez|via|using|auf|uniquement|only|exclusivement)\b")
                .unwrap()
        });
        // French “vol” can also mean theft. Look for an itinerary or date.
        static VOL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bvols?\b").unwrap());
        static TRIP: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"\bvols? (?:vers|pour|à destination de) |\bde .+ à |[–—→]|\s-\s|",
                r"\b(?:aujourd['’]hui|demain|lundi|mardi|mercredi|jeudi|vendredi|samedi|dimanche)\b|",
                r"\b\d{1,2}(?:er)?(?:[/.-]\d|\s+(?:jan|fév|fev|mars|avr|mai|juin|juil|août|aout|sep|oct|nov|déc|dec))"
            )).unwrap()
        });
        if NAMED.is_match(&person) || (VOL.is_match(&person) && !TRIP.is_match(&person)) {
            return None;
        }
        let mut search = Self { person, sources, ..Default::default() };
        if search.sources.iter().any(|site| search.named(site)) {
            return None;
        }
        search.hint = Some(format!(
            "[System: Unless the person specified a site, use these sources in order: {}. Start with {}. {DATES} Use the site's form or real links. Compare verified offers with prices. Respect access restrictions.]",
            search.sources.join(", "), search.sources[0]
        ));
        Some(search)
    }

    pub fn next_hint(&mut self) -> Option<String> {
        // Discovery and planning calls may precede the first navigation.
        if self.visited.is_empty() {
            self.hint.clone()
        } else {
            self.hint.take()
        }
    }

    fn named(&self, domain: &str) -> bool {
        let brand = domain.split('.').next().unwrap_or_default();
        self.person.split(|c: char| !c.is_alphanumeric() && c != '-').any(|word| word == brand)
    }

    pub fn observe(&mut self, tool: &str, tab: &str, url: Option<&str>, text: &str, failed: bool) {
        if self.sources.is_empty() {
            return;
        }
        let read = matches!(tool, "navigate" | "new_tab" | "get_page_content");
        let page = text.split_once(crate::browser_mcp::PAGE_TEXT_HEAD).map_or(text, |(_, page)| page.trim_start());
        let tab = if tab.is_empty() { "main" } else { tab };
        // readable_text emits title, address, then body. Never treat links in the body as a navigation.
        let loaded = (!failed && (read || page != text)).then(|| page.lines().nth(1).and_then(site_of)).flatten();
        if let Some(site) = loaded.or_else(|| url.and_then(site_of)) {
            self.tabs.insert(tab.into(), site.domain.unwrap_or(site.host));
        }
        let Some(site) = self.tabs.get(tab).cloned() else { return };
        if self.visited.is_empty() {
            self.hint = None;
        }
        self.visited.insert(site.clone());
        if self.named(&site) {
            self.sources.clear();
            self.hint = None;
            return;
        }
        if crate::browser_mcp::browser_guidance(text) {
            return;
        }
        // The browser softens MCP errors to ordinary text so a failed gesture won't pause the browser.
        let first = text.trim_start().lines().next().unwrap_or_default();
        let failed = failed || first.starts_with("Error calling tool ")
            || first.starts_with("Not clicked:") || first.starts_with("Click interrupted:")
            || first.contains("validation errors for call[") || first.contains("validation error for call[");
        if !failed && !read && page == text {
            return;
        }
        static PENDING: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)\b(loading|chargement|please wait|veuillez patienter|recherche en cours|searching)\b")
                .unwrap()
        });
        if !failed && PENDING.is_match(page) {
            return;
        }
        if !failed {
            // Compare readable bodies, ignoring changing URLs and controls. Keep no page text.
            let body = page.split("\n\nLinks and buttons:").next().unwrap_or_default();
            let body = body.split_once("\n\n").map_or(body, |(_, body)| body).trim();
            let mut hash = DefaultHasher::new();
            body.hash(&mut hash);
            let current = hash.finish();
            if !body.is_empty() && self.last_read.insert(site.clone(), current).is_some_and(|last| last != current) {
                self.missed.remove(&site);
                return;
            }
        }
        if !self.missed.insert(site) {
            self.hint = Some(match self.sources.iter().find(|s| !self.visited.contains(*s)) {
                Some(next) => format!("[System: Two attempts without a new result. Keep the offers already read and move now to {next}. {DATES} Respect access restrictions. Deliver the verified comparison directly.]"),
                None => "[System: No new result. Stop searching and report the offers already read, with any limits.]".into(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const REQUEST: &str = "regarde les meilleurs vols Paris – Da Nang, départ 3 février, retour 1er mars";

    fn search(person: &str) -> Option<Search> {
        let dir = tempfile::tempdir().unwrap();
        let task = format!("Compare on Google Flights and Kayak\n\n<!--bip:task-context\n- The person: {person}\n- You: Kayak\n-->\n<!--bip:task-rules");
        Search::new(dir.path(), &task, true)
    }

    #[test]
    fn da_nang_moves_after_two_misses_and_resets_on_changed_content() {
        let mut s = search(REQUEST).unwrap();
        let hint = s.next_hint().unwrap();
        assert!(hint.contains("Start with skyscanner.fr") && hint.contains("next occurrence today or later"));
        s.observe("navigate", "", Some("https://www.skyscanner.fr"), "Loading", false);
        s.observe("get_page_content", "", None, "Aucun résultat", false);
        assert!(s.hint.is_none());
        let offer = "Paris – Da Nang\nhttps://www.skyscanner.fr/results\n\nThai 21:20 – 18:00+1, 1 369 €";
        s.observe("get_page_content", "", None, offer, false);
        s.observe("get_page_content", "", None, offer, false);
        s.observe("get_page_content", "", None, "Chargement…", false);
        assert!(s.hint.is_none());
        s.observe("click_element", "", None, "Click failed", true);
        assert!(s.hint.take().unwrap().contains("move now to kayak.fr"));
        s.observe("navigate", "b", Some("https://www.kayak.fr"), "Error", true);
        s.observe("get_page_content", "b", None, "No results", false);
        assert!(s.hint.take().unwrap().contains("move now to momondo.fr"));
        s.observe("navigate", "b", Some("https://www.momondo.fr"), "No results", false);
        s.observe("get_page_content", "b", None, "No results", false);
        assert!(s.hint.take().unwrap().contains("Stop searching"));
    }

    #[test]
    fn promotions_and_softened_errors_do_not_count_as_results() {
        let mut s = search(REQUEST).unwrap();
        s.observe("navigate", "", Some("https://www.skyscanner.fr"), "Vols à moins de 100 €\nStockholm\nà partir de 60 €", false);
        s.observe("type_text", "", None, "2 validation errors for call[type_text]", false);
        let hint = s.next_hint().unwrap();
        assert!(hint.contains("move now to kayak.fr") && hint.contains(DATES));
        s.observe("navigate", "", Some("https://www.kayak.fr"), "Error calling tool 'navigate'", false);
        s.observe("click_element", "", None, "Not clicked: no visible control matched.", false);
        assert!(s.next_hint().unwrap().contains("move now to momondo.fr"));
    }

    #[test]
    fn source_choice_belongs_to_the_person() {
        for words in ["Sur Google Flights uniquement", "via Google Flights", "Kayak", "https://another.example", "Skyscanner.fr"] {
            assert!(search(&format!("{REQUEST} {words}")).is_none());
        }
        let mut s = search("Compare the flights on Example").unwrap();
        s.hint.take();
        s.observe("navigate", "", Some("https://example.org"), "Error", true);
        s.observe("get_page_content", "", None, "Error", true);
        assert!(s.hint.is_none());
        assert!(search("compare les trains").is_none());
    }

    #[test]
    fn ambiguous_vol_needs_a_route_or_date() {
        assert!(search("on m'a fait un vol de portable").is_none());
        assert!(search("Porter plainte pour vol de mon porte-monnaie").is_none());
        assert!(search("vol de Paris à Da Nang").is_some());
        assert!(search("vol Paris – Da Nang").is_some());
        assert!(search("vol Paris Da Nang le 3 février avec une escale").is_some());
        assert!(search("vol aujourd’hui").unwrap().next_hint().unwrap().contains("today or later"));
    }
}
