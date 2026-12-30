//! The card « Marc · Ouvrir » under a reply that tells what a page of the Carnet holds (Alex, 30/12: « quand il mentionne
//! quelque chose dans le notebook et que tu lui poses une question de mémoire, il peut mettre un lien plus grand comme
//! pour les outils vers la bonne note »): the same card as the tools' (open_screen.rs), opening the page at its section.
//!
//! Decided once, at the turn's end (runs.rs), without a model nor a list of words:
//! - the turn only looked things up (turn_restart.rs `read_only`): one that wrote, set or asked anything used the
//!   Carnet for something else;
//! - of the pages it read, found, or was given beside the message (tools.rs `near_note`: most questions of memory are
//!   answered from there, no tool called), the one whose facts make the most of the reply, a quarter of its words at
//!   least (`page_of`). « Marc est végétarien » before four recipes, or a list for a trip, stays far under.
//!
//! The choice is a line of the reads journal ({…, page_id, how: told, section?, folder}: 90 days, gone with a page
//! forgotten), read with the conversation (`cards`): its page by its id, under its name of now. No card once the page is
//! erased, filed in another folder or in the private health part, whose pages never get one (`carnet_line` names none).

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::reads::{self, Span};
use super::{Page, Part};
use crate::config::Config;
use crate::tools_knowledge as tk;

/// The card's screen (open_screen.rs): an app that doesn't know it draws nothing.
pub const SCREEN: &str = "carnet.page";

/// The words that count: four letters or more, and every number.
fn words(text: &str) -> HashSet<String> {
    super::fold(text).split(' ').filter(|w| w.len() > 3 || w.bytes().any(|b| b.is_ascii_digit())).map(str::to_string).collect()
}

/// What the reply says: without the questions it asks back (« Tu veux que je te le rappelle ? »), unless it is one.
fn said(reply: &str) -> String {
    let told: String = reply.split_inclusive(['\n', '.', '!', '?', '…']).filter(|s| !s.trim_end().ends_with('?')).collect();
    if told.trim().is_empty() { reply.to_string() } else { told }
}

/// The page of `pages` that `reply` tells, and its section when nearly all comes from one. A fact is told when most of its
/// words, or of its answer's (« Pointure : 36 »), are in the reply: a long page shares words with any reply, never whole
/// facts. The page's name, said by any reply about it, counts for nothing.
pub fn page_of<'a>(pages: &'a [(String, Page)], reply: &str) -> Option<(&'a str, &'a Page, Option<&'static str>)> {
    let reply = words(&said(reply));
    let mut best = None;
    let mut most = 0.25;
    for (path, page) in pages {
        let name = words(&page.title);
        let reply: HashSet<&String> = reply.iter().filter(|w| !name.contains(*w)).collect();
        let mut told: HashSet<String> = HashSet::new();
        let mut sections: Vec<(String, usize)> = Vec::new();
        for (section, facts) in page.sections() {
            let mut here: HashSet<String> = HashSet::new();
            for fact in facts {
                let held = |text: &str| {
                    let all: HashSet<String> = words(text).into_iter().filter(|w| !name.contains(w)).collect();
                    let held: HashSet<String> = all.iter().filter(|w| reply.contains(w)).cloned().collect();
                    (held.len() * 2 > all.len(), held)
                };
                let (most, said) = held(&fact.text);
                if most || super::lexicon::split_label(&fact.text).is_some_and(|(_, answer)| held(&answer).0) {
                    here.extend(said);
                }
            }
            sections.push((section, here.len()));
            told.extend(here);
        }
        let share = told.len() as f64 / reply.len().max(1) as f64;
        if share >= most && best.as_ref().is_none_or(|_| share > most) {
            most = share;
            let section = sections.iter().max_by_key(|(_, n)| *n).filter(|(_, n)| n * 4 >= told.len() * 3);
            best = Some((path.as_str(), page, section.and_then(|(name, _)| super::template::resolve(&page.kind(), name))));
        }
    }
    best
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// The end at `at` of a turn that only looked things up: the page its `reply` tells, kept in the journal.
pub fn keep(config: &Config, agent: &str, session: &str, run: &str, reply: &str, at: f64) {
    let ids = reads::pages_of(agent, session, run);
    if ids.is_empty() || crate::family_thread::is_common(config, agent) {
        return;
    }
    let pages: Vec<(String, Page)> =
        super::all_pages(config, Part::Main).into_iter().filter(|(_, p)| ids.contains(&p.id()) && p.kind() != "inbox").collect();
    if let Some((path, page, section)) = page_of(&pages, reply) {
        reads::log_told(config, json!({"at": at, "agent": agent, "session": session, "run": run, "page_id": page.id(),
                                       "how": reads::TOLD, "section": section, "folder": folder(path)}));
    }
}

/// The card's body of each turn of `spans` that has one, by turn.
pub fn cards(config: &Config, agent: &str, lang: &str, spans: &[Span]) -> HashMap<String, Value> {
    let told: Vec<(String, crate::Dict)> = reads::told(config, agent)
        .into_iter()
        .filter_map(|e| Some((spans[reads::owner(spans, &e)?].turn.clone(), e)))
        .collect();
    if told.is_empty() {
        return HashMap::new();
    }
    let pages = super::all_pages(config, Part::Main);
    told.into_iter()
        .filter_map(|(turn, e)| {
            let field = |k: &str| tk::str_or_empty(e.get(k));
            let (path, page) = pages.iter().find(|(p, page)| page.id() == field("page_id") && folder(p) == field("folder"))?;
            let title = if page.kind() == "self" { super::words(lang).me } else { page.title.as_str() };
            let page = json!({"id": page.id(), "path": path, "kind": page.kind(), "icon": page.icon(), "section": e.get("section")});
            Some((turn, json!({"kind": crate::open_screen::KIND, "screen": SCREEN, "text": title, "page": page})))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notebook::tests_config;
    use crate::notebook::{note, Who};

    fn page(kind: &str, title: &str, body: &str) -> (String, Page) {
        (format!("Personnes/{title}.md"), Page { body: body.into(), ..Page::new(kind, title) })
    }

    fn marc() -> (String, Page) {
        page("person", "Marc Delorme", "## Qui c'est\n- Ami d'enfance, menuisier à Rezé\n## Dates\n- Anniversaire : 14 mars\n\
            ## Goûts et préférences\n- Végétarien\n- Fan de vinyles de soul\n")
    }

    /// Replies of the offer's models (lab 30/12), French and English.
    #[test]
    fn a_reply_made_of_a_page_opens_it_at_its_section() {
        let pages = [marc(), page("person", "Léa Martin", "## Goûts et préférences\n- Pointure : 36\n- Aime le jazz et le dessin\n\
            ## Idées cadeaux\n- A parlé en novembre d'un carnet de croquis Moleskine A5\n")];
        for (reply, title, section) in [
            ("L'anniversaire de Marc, c'est le **14 mars**.\n\nTu veux que je te le rappelle quelques jours avant ?", "Marc Delorme", Some("dates")),
            ("36, d'après ton carnet.", "Léa Martin", Some("tastes")),
            ("Du **36** 👠", "Léa Martin", Some("tastes")),
            ("Un carnet de croquis Moleskine A5 — elle en a parlé en novembre. Ça colle avec son goût pour le dessin.", "Léa Martin", Some("gifts")),
            // the whole page: its top
            ("Marc est un ami d'enfance, menuisier à Rezé. Il est végétarien, fan de vinyles de soul, et né un 14 mars.", "Marc Delorme", None),
        ] {
            let (_, page, at) = page_of(&pages, reply).expect(reply);
            assert_eq!((page.title.as_str(), at), (title, section), "{reply}");
        }
        let trip = [page("trip", "Lisbon, February 2027", "## Transport\n- Outbound: Bristol → Lisbon, Saturday 13 February at 6:50\n- No checked luggage\n")];
        let found = page_of(&trip, "6:50 in the morning, Saturday 13 February, from Bristol to Lisbon.\n\nThat's an early one — you'll want to be at the airport around 4:45.");
        assert_eq!(found.expect("the flight").2, Some("transport"));
    }

    #[test]
    fn a_reply_that_only_uses_a_page_or_names_it_opens_nothing() {
        for reply in [
            "Marc est végétarien, donc un plat sans viande : risotto aux champignons, curry de pois chiches, tarte à la courge ou \
             gratin de légumes d'hiver, avec une salade et une mousse au chocolat.",
            "```draft\nSalut Marc, bonne année à toi ! On se fait une soirée vinyles bientôt ? À très vite.\n```\nTu veux que je le raccourcisse ?",
            "Je n'ai rien noté sur l'adresse de Marc Delorme.",
            "Avec plaisir !",
            "",
        ] {
            assert!(page_of(&[marc()], reply).is_none(), "{reply}");
        }
    }

    /// A long page has many of any reply's words, scattered: not a fact of it is told.
    #[test]
    fn a_long_page_is_not_told_by_its_common_words() {
        let facts: String = ["avec les enfants en février pour voir leurs grands-parents à la mer", "beaucoup de pluie pendant le séjour de novembre",
            "une veste chaude et des chaussures pour marcher le soir", "quelques jours entre amis dans une grande maison",
            "prévoir du temps pour la cuisine et le marché du matin"].iter().map(|f| format!("- {f}\n")).collect();
        let long = page("subject", "Vacances", &format!("## Historique\n{facts}"));
        let reply = "En février, il fait doux avec quelques averses : prévois une veste, des chaussures fermées et un pull pour \
                     les soirées. La mer reste froide, et le vent souffle beaucoup sur la côte.";
        assert!(page_of(&[long], reply).is_none());
    }

    #[test]
    fn the_card_follows_its_page_and_goes_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let config = tests_config(dir.path());
        let who = Who::you(&config);
        let path = note(&config, Part::Main, "person", "Marc Delorme", "dates", &["Anniversaire : 14 mars".into()], &[], "", "", &who).unwrap().path;
        let id = crate::notebook::all_pages(&config, Part::Main).iter().find(|(p, _)| *p == path).unwrap().1.id();
        let spans = [Span { turn: "m1".into(), session: "s".into(), from: 100.0, to: 200.0 }, Span { turn: "m2".into(), session: "s".into(), from: 200.0, to: f64::MAX }];
        let cards = || cards(&config, "vie", "fr", &spans);
        let reply = "L'anniversaire de Marc, c'est le 14 mars.";
        // no page read, found or given in the turn: nothing
        keep(&config, "vie", "s", "run-told", reply, 110.0);
        assert!(cards().is_empty());
        reads::beside("vie", "s", vec![id.clone()]);
        keep(&config, "vie", "s", "run-told", reply, 110.0);
        assert_eq!(cards()["m1"], json!({"kind": "open_screen", "screen": "carnet.page", "text": "Marc Delorme",
            "page": {"id": id, "path": path, "kind": "person", "icon": null, "section": "dates"}}));
        assert!(!cards().contains_key("m2") && super::cards(&config, "other", "fr", &spans).is_empty());
        // no read: « A consulté… » and « Lu récemment » have nothing of it
        assert!(reads::entries(&config).is_empty() && reads::lines(&config, "vie", "fr", &spans).is_empty());
        // the next message's pages take the place of these
        reads::beside("vie", "s", Vec::new());
        keep(&config, "vie", "s", "run-told-2", reply, 210.0);
        assert_eq!(cards().len(), 1);
        // renamed: found by its id, under its new name; filed in another folder, or erased: no card
        let base = crate::notebook::part_root(&config, Part::Main);
        let text = std::fs::read_to_string(base.join(&path)).unwrap();
        std::fs::remove_file(base.join(&path)).unwrap();
        assert!(cards().is_empty());
        let named = path.replace("Marc Delorme", "Marc Durand");
        std::fs::write(base.join(&named), text.replace("Marc Delorme", "Marc Durand")).unwrap();
        assert_eq!((&cards()["m1"]["text"], &cards()["m1"]["page"]["path"]), (&json!("Marc Durand"), &json!(named)));
        std::fs::create_dir_all(base.join("Ailleurs")).unwrap();
        std::fs::rename(base.join(&named), base.join("Ailleurs/Marc Durand.md")).unwrap();
        assert!(cards().is_empty());
        std::fs::rename(base.join("Ailleurs/Marc Durand.md"), base.join(&named)).unwrap();
        assert_eq!(cards().len(), 1);
        reads::drop_page(&config, &id).unwrap();
        assert!(cards().is_empty());
    }
}
