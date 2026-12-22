//! What an agent filed apart, taken back or corrected by it (22/12: « oublie ça » left « allergique aux noix » in
//! « À ranger », the tool said « No page « Toi » » and the agent told the person it was gone).
//!
//! A health text never lands on the shared page the agent named (notebook::file_apart): it is in the private health
//! part, or in « À ranger » with the page it was meant for (« Papa : … »). `notebook_write {fix}` looks for its passage
//! on the pages the agent may read first ([`fix`]); not there, it goes on with what the agent filed apart itself
//! ([`take_back`]), and the tool's answer is the same whether something was there or not (tools.rs `APART`).
//!
//! Whose line it is: the line's own signature (« — *Vie, 2026-12-22* ») is a shown name, which two agents may share
//! and a nightly pass or an import writes too, so the journal says it ([`own_lines`]): a line that a change made by this
//! agent, in one of its turns (`session`: only a tool call has one, an import, the archives and the nightly pass have
//! none), added to the private part or to « À ranger », signed with its name. Nothing else is touched: not the health
//! agent's lines, nor the person's, nor another agent's.

use std::collections::HashSet;

use super::*;

/// What became of one correction ([`fix`]).
pub(super) enum Fix {
    /// Done on the page of this rank among those given: what `edit` did, and its summary.
    On(usize, Written, String),
    /// The passage is on none of them: what the agent filed apart itself was looked at. Whether something was there is
    /// never said.
    Apart,
}

/// The changes of the journal that write a line of the agent's (a fact, its correction, a task).
const WRITES: [&str; 6] = ["create", "note", "correct", "task_add", "task_done", "task_open"];

/// The lines of the private health part and of « À ranger » that `agent` wrote itself, in its turns.
pub(super) fn own_lines(config: &Config, agent: &str) -> HashSet<String> {
    let inboxes: Vec<String> = WORDS.iter().map(Words::inbox_path).collect();
    let get = |e: &Dict, key: &str| tk::str_or_empty(e.get(key));
    let version = |e: &Dict, key: &str| version_text(config, &get(e, key)).unwrap_or_default();
    let mut out = HashSet::new();
    for e in history(config, None, None, usize::MAX) {
        let apart = get(&e, "part") == Part::Health.as_str() || inboxes.contains(&get(&e, "path"));
        if !apart || get(&e, "by") != agent || !e.contains_key("session") || !WRITES.contains(&get(&e, "action").as_str()) {
            continue;
        }
        let name = signature(&get(&e, "name"));
        let (before, after) = (version(&e, "before"), version(&e, "after"));
        let had: HashSet<&str> = before.lines().map(str::trim).collect();
        out.extend(after.lines().map(str::trim).filter(|l| !had.contains(l) && signed(l, &name)).map(str::to_string));
    }
    out
}

/// Whether `id` is a task of the private health part that `agent` added.
pub(super) fn own_task(config: &Config, agent: &str, id: &str) -> bool {
    let id = id.trim().trim_start_matches('^');
    !id.is_empty() && own_lines(config, agent).iter().any(|l| Task::parse(l, Part::Health).is_some_and(|t| t.id == id))
}

fn signed(line: &str, name: &str) -> bool {
    match Task::parse(line, Part::Health) {
        Some(task) => task.who == name,
        None => split_attribution(line).1.is_some_and(|(who, _)| who == name),
    }
}

/// The page a correction names, for the lines filed apart: they were filed under the name the agent gave then.
struct Meant<'a> {
    config: &'a Config,
    /// The names it goes by, folded: the one said, the shared page's title and nicknames.
    names: Vec<String>,
    /// The shared page, when there is one.
    shared: Option<&'a Found>,
    me: bool,
    tasks: bool,
    /// Words that say someone else ([`others`]).
    others: Vec<String>,
}

impl Meant<'_> {
    fn is(&self, name: &str) -> bool {
        self.names.contains(&fold(name))
            || self.shared.is_some_and(|s| find(self.config, &[Part::Main], name).is_some_and(|f| f.path == s.path))
    }

    /// The private part's pages it means: those of exactly that name, else the only one that has it as a nickname.
    fn pages(&self) -> Vec<(String, Page)> {
        let w = words(&language(self.config));
        let all = all_pages(self.config, Part::Health);
        if self.tasks {
            return all.into_iter().filter(|(path, _)| *path == w.tasks_path()).collect();
        }
        let mut found: Vec<(String, Page)> = all
            .into_iter()
            .filter(|(path, page)| KINDS.contains(&page.kind().as_str())
                && (self.me && *path == w.self_path() || self.names.iter().any(|n| page.named(n)) || self.is(&page.title)))
            .collect();
        if found.len() > 1 {
            found.retain(|(_, page)| self.names.contains(&fold(&page.title)));
        }
        found
    }

    /// A line of « À ranger » filed for this page: where what it says starts (after « Papa : »); None: another's.
    /// `old`: the passage asked: said whole, a line that names someone (« Papa est allergique ») may be « Toi »'s.
    fn starts(&self, text: &str, old: &str) -> Option<usize> {
        if let Some((name, _)) = text.split_once(" : ") {
            if self.is(name) {
                return Some(name.len() + 3);
            }
        }
        let folded = fold(text);
        let named = !self.me && self.names.iter().any(|n| forget::has_words(&folded, n));
        (named || (self.me || self.tasks) && (folded == fold(old) || for_the_person(text, &self.others))).then_some(0)
    }
}

/// The words that say someone else than the person: the relations (« papa ») and the names of the people's pages.
pub(super) fn others(config: &Config) -> Vec<String> {
    let pages = [Part::Main, Part::Health].into_iter().flat_map(|part| all_pages(config, part));
    let names = pages.filter(|(_, p)| p.kind() == "person").flat_map(|(_, p)| {
        std::iter::once(p.title.clone()).chain(p.aliases()).flat_map(|n| {
            let name = fold(&n);
            [name.split(' ').next().unwrap_or("").to_string(), name]
        }).collect::<Vec<_>>()
    });
    groups::CLOSE.iter().map(|w| w.to_string()).chain(names).filter(|n| n.chars().count() >= 2).collect()
}

/// Whether a line of « À ranger » filed apart names no page (« Allergique aux noix », « Allergie : noix ») nor anyone
/// (`file_apart` leaves « Papa est allergique » as it is said): it was for the person's own page.
pub(super) fn for_the_person(text: &str, others: &[String]) -> bool {
    let folded = fold(text);
    !others.iter().any(|name| forget::has_words(&folded, name))
        && text.split_once(" : ").is_none_or(|(label, _)| lexicon::label_of(label).is_some() || lexicon::extracted_health(label))
}

/// The ranks of the lines `old` means among `texts` (None: a line not to touch): those it says whole (a fact filed in
/// two sentences is two lines), else the first that holds it, as on any page (`correct_fact`). Never a line that says
/// less (« Allergique aux noix » for « Allergique aux noix de cajou »): nobody would see it go.
fn matching(texts: &[Option<String>], old: &str, lang: &str) -> Vec<usize> {
    let wanted = fold(old);
    if wanted.is_empty() {
        return Vec::new();
    }
    let mut said: Vec<String> = template::split_fact(old).iter().map(|piece| fold(&lexicon::reshape(piece, lang))).collect();
    said.push(wanted.clone());
    let ranks = |test: &dyn Fn(&String) -> bool| -> Vec<usize> {
        texts.iter().enumerate().filter(|(_, t)| t.as_ref().is_some_and(test)).map(|(i, _)| i).collect()
    };
    let whole = ranks(&|t: &String| said.contains(t));
    if !whole.is_empty() {
        return whole;
    }
    ranks(&|t: &String| t.contains(&wanted)).into_iter().take(1).collect()
}

/// `old` replaced by `new` (empty: removed) on the first of `pages` (what the agent may read) that says it, as `edit`
/// does; on none, in what this agent filed apart itself. A new health text is kept apart in any case.
pub(super) fn fix(
    config: &Config,
    pages: &[Found],
    query: &str,
    kind: &str,
    old: &str,
    new: &str,
    who: &Who,
) -> anyhow::Result<Fix> {
    let _guard = lock();
    for (rank, page) in pages.iter().enumerate() {
        let says = read_page_text(config, page.part, &page.path)
            .is_some_and(|text| correct_fact(&Page::parse(&text, "").body, old, "", who, "").is_some());
        if says {
            let (written, change) = edit_locked(config, &[page.part], &page.path, old, new, "", None, "", None, who)?;
            return Ok(Fix::On(rank, written, change));
        }
    }
    let shared = pages.iter().find(|p| p.part == Part::Main);
    let title = pages.first().map_or(query, |p| p.page.title.as_str());
    if !new.trim().is_empty() && forget::is_forgotten(config, new, title) {
        return refuse(NOT_BACK);
    }
    take_back(config, shared, query, kind, title, old, new, who)?;
    Ok(Fix::Apart)
}

#[allow(clippy::too_many_arguments)]
fn take_back(
    config: &Config,
    shared: Option<&Found>,
    query: &str,
    kind: &str,
    title: &str,
    old: &str,
    new: &str,
    who: &Who,
) -> anyhow::Result<()> {
    let lang = language(config);
    let w = words(&lang);
    let mut names = vec![fold(query)];
    if let Some(page) = shared.map(|s| &s.page) {
        names.extend(std::iter::once(&page.title).chain(&page.aliases()).map(|n| fold(n)));
    }
    let shared_kind = shared.map(|s| s.page.kind()).unwrap_or_default();
    let me = self_word(query) || shared_kind == "self" || query == w.self_path();
    let tasks = shared_kind == "tasks" || fold(query) == fold(w.tasks) || query == w.tasks_path();
    // (a task says who it is about: « Emmener papa à sa prise de sang »)
    let others = if tasks { Vec::new() } else { others(config) };
    let meant = Meant { config, names, shared, me, tasks, others };
    let own = own_lines(config, who.agent.as_deref().unwrap_or(&who.by));
    let new = tk::head(&tk::squeeze(new.trim().trim_start_matches("- ")), 600).to_string();
    // where the new text went: in the place of the first line taken back
    let mut placed = new.is_empty();

    for (path, mut page) in meant.pages() {
        let before = read_page_text(config, Part::Health, &path);
        let mut lines = body_lines(&page.body);
        let texts: Vec<Option<String>> = lines
            .iter()
            .map(|l| own.contains(l.trim()).then(|| fold(&split_attribution(l.trim().trim_start_matches("- ")).0)))
            .collect();
        let ranks = matching(&texts, old, &lang);
        let Some(first) = ranks.first().copied() else { continue };
        let was = split_attribution(lines[first].trim().trim_start_matches("- ")).0;
        let summary = if new.is_empty() { format!("− {was}") } else { format!("{was} → {new}") };
        replace(&mut lines, &ranks, (!placed).then(|| format!("- {new}{}", attribution(who, &today()))));
        placed = true;
        let body = lines.join("\n") + "\n";
        page.body = if meant.tasks { body } else { template::normalize(&page.kind(), &lang, w.brief, &body).body };
        page.touch();
        commit(config, Part::Health, &path, before.as_deref(), Some(&page.render()), who, "correct", &summary)?;
        archive_logs(config, Part::Health, &path, &mut page, &lang)?;
    }

    let path = w.inbox_path();
    if let Some(before) = read_page_text(config, Part::Main, &path) {
        let mut page = Page::parse(&before, w.inbox);
        let mut lines = body_lines(&page.body);
        let said = |l: &String| split_attribution(l.trim().trim_start_matches("- ")).0;
        let starts = |l: &String| own.contains(l.trim()).then(|| meant.starts(&said(l), old)).flatten();
        let texts: Vec<Option<String>> = lines.iter().map(|l| starts(l).map(|at| fold(&said(l)[at..]))).collect();
        let ranks = matching(&texts, old, &lang);
        if let Some(first) = ranks.first().copied() {
            let name = said(&lines[first])[..starts(&lines[first]).unwrap_or(0)].to_string();
            replace(&mut lines, &ranks, (!placed).then(|| format!("- {name}{new}{}", attribution(who, &today()))));
            placed = true;
            page.body = without_empty_sections(&lines);
            page.touch();
            // (its summary never says what: « À ranger » has only counts in the journal)
            let summary = format!("{} entries", ranks.len());
            commit(config, Part::Main, &path, Some(&before), Some(&page.render()), who, "correct", &summary)?;
        }
    }
    // nothing of the agent's to correct: a new health text is filed as one it notes is
    if !placed && !tasks && lexicon::extracted_health(&new) {
        let kind = if shared_kind.is_empty() { kind } else { &shared_kind };
        file_apart(config, if me { "self" } else { kind }, title, "", &[new], &[], who)?;
    }
    Ok(())
}

/// The lines of these ranks taken out, `new` in the place of the first.
fn replace(lines: &mut Vec<String>, ranks: &[usize], new: Option<String>) {
    for at in ranks.iter().rev() {
        lines.remove(*at);
    }
    if let (Some(new), Some(first)) = (new, ranks.first()) {
        lines.insert(*first, new);
    }
}

#[cfg(test)]
mod tests {
    use super::tools::{RECORD, TASK, WRITE};
    use super::*;

    fn setup() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = tests_config(dir.path());
        for (name, shown) in [("quotidien", "Vie"), ("budget", "Budget"), ("sante", "Forme")] {
            let agent = crate::config::AgentConfig { name: name.into(), display_name: shown.into(), ..Default::default() };
            config.agents.insert(name.into(), agent);
        }
        update_state(&config, |s| {
            s.insert("language".into(), json!("fr"));
        })
        .unwrap();
        (dir, config)
    }

    fn run(config: &Config, agent: &str, tool: &str, arguments: Value) -> String {
        let turn = reads::Turn { run: Some("r1".into()), session: Some("s1".into()), ..Default::default() };
        let result = tools::call(config, agent, tool, arguments.as_object().unwrap(), &turn).unwrap();
        result["content"][0]["text"].as_str().unwrap().to_string()
    }

    fn write(config: &Config, agent: &str, arguments: Value) -> String {
        run(config, agent, WRITE, arguments)
    }

    fn fix(config: &Config, agent: &str, page: &str, old: &str, new: &str) -> String {
        write(config, agent, json!({"page": page, "fix": [{"old": old, "new": new}]}))
    }

    /// Everything kept now (the history left out), both parts.
    fn kept(config: &Config) -> String {
        let all = [Part::Main, Part::Health].into_iter().flat_map(|part| all_pages(config, part));
        all.map(|(path, page)| format!("[{path}]\n{}\n", page.body)).collect()
    }

    fn cards(config: &Config) -> usize {
        read_state(config).get("cards").and_then(Value::as_array).map_or(0, Vec::len)
    }

    /// The bug of 22/12, with « Toi » there or not, with a health agent or not: noted, taken back, gone from the disk.
    #[test]
    fn a_health_fact_filed_apart_is_taken_back() {
        for (page_there, health) in [(false, false), (true, false), (false, true), (true, true)] {
            let (_dir, config) = setup();
            crate::health::set_enabled(&config, "sante", health).unwrap();
            if page_there {
                write(&config, "quotidien", json!({"page": "Toi", "kind": "self", "facts": ["Habite à Lyon"]}));
            }
            let nothing = fix(&config, "quotidien", "Toi", "allergique aux noix", "");
            let said = write(&config, "quotidien", json!({"page": "Toi", "kind": "self", "facts": ["Allergique aux noix"]}));
            assert_eq!(said, "Saved apart (health): not in the shared part.");
            assert!(kept(&config).contains("Allergique aux noix"));
            let said = fix(&config, "quotidien", "Toi", "allergique aux noix", "");
            assert!(!kept(&config).contains("noix"), "{page_there} {health}: {}", kept(&config));
            assert!(!kept(&config).contains("## Vie"), "an empty section goes: {}", kept(&config));
            assert_eq!(kept(&config).contains("Habite à Lyon"), page_there);
            // told as when nothing is there, and never as gone
            assert_eq!(said, nothing);
            assert!(said.starts_with("Not ") && said.contains("Don't say it is erased"), "{said}");
            // a change like another: in the journal, taken back by the person
            let change = history(&config, None, None, 1).remove(0);
            assert_eq!((change["action"].as_str(), change["by"].as_str()), (Some("correct"), Some("quotidien")));
            assert!(health || !change["summary"].as_str().unwrap().contains("noix"));
            assert!(undo_change(&config, change["id"].as_str().unwrap(), &Who::you(&config)).unwrap());
            assert!(kept(&config).contains("Allergique aux noix"));
        }
    }

    #[test]
    fn said_whole_or_filed_in_two_sentences_it_goes_too() {
        for health in [false, true] {
            let (_dir, config) = setup();
            crate::health::set_enabled(&config, "sante", health).unwrap();
            let fact = "Allergique aux noix. Garde toujours son traitement contre l'asthme avec lui";
            write(&config, "quotidien", json!({"page": "Toi", "facts": [fact, "Allergique au pollen"]}));
            fix(&config, "quotidien", "Toi", fact, "");
            let now = kept(&config);
            assert!(!now.contains("noix") && !now.contains("asthme") && now.contains("pollen"), "{now}");
        }
    }

    #[test]
    fn a_correction_stays_apart_on_its_page() {
        for health in [false, true] {
            let (_dir, config) = setup();
            crate::health::set_enabled(&config, "sante", health).unwrap();
            write(&config, "quotidien", json!({"page": "Papa", "kind": "person", "facts": ["Aime le jardinage"]}));
            write(&config, "quotidien", json!({"page": "Papa", "kind": "person", "facts": ["Contrôle cardiaque le 3"]}));
            write(&config, "quotidien", json!({"page": "Toi", "facts": ["Contrôle cardiaque le 9"]}));
            let said = fix(&config, "quotidien", "Papa", "cardiaque le 3", "Contrôle cardiaque le 5");
            assert!(said.contains("The new health text is kept apart."), "{said}");
            let now = kept(&config);
            assert!(!now.contains("cardiaque le 3") && now.contains("cardiaque le 9"), "{now}");
            let line = if health { "- Contrôle cardiaque le 5 — *Vie" } else { "- Papa : Contrôle cardiaque le 5 — *Vie" };
            assert!(now.contains(line), "{now}");
            assert!(!read_page_text(&config, Part::Main, "Personnes/Papa.md").unwrap().contains("cardiaque"));
            // « Toi » never takes Papa's line
            fix(&config, "quotidien", "Toi", "cardiaque le 5", "");
            assert!(kept(&config).contains("cardiaque le 5"));
            // nothing of its own there: a new health text is noted, not lost; a plain one is said not saved
            let said = fix(&config, "quotidien", "Papa", "tension", "Prend un traitement pour la tension");
            assert!(said.contains("kept apart") && kept(&config).contains("traitement pour la tension"), "{said}");
            let said = fix(&config, "quotidien", "Papa", "piscine", "Aime la mer");
            assert!(said.contains("give it in facts") && !kept(&config).contains("la mer"), "{said}");
        }
    }

    /// Only the agent's own lines, and one answer for all: the health agent's, the person's, another agent's, a scan's
    /// under this agent's name (`note_apart`, no turn), nobody's.
    #[test]
    fn nothing_of_the_others_is_touched_nor_told() {
        for health in [false, true] {
            let (_dir, config) = setup();
            crate::health::set_enabled(&config, "sante", health).unwrap();
            let me = Who::agent(&config, "quotidien");
            write(&config, "budget", json!({"page": "Toi", "facts": ["Allergique aux crevettes"]}));
            note_apart(&config, "Toi", &["Allergique aux arachides".into()], &me).unwrap();
            if health {
                write(&config, "sante", json!({"page": "Toi", "private": true, "facts": ["Allergique aux noix"]}));
                note(&config, Part::Health, "self", "Toi", "", &["Asthme léger".into()], &[], "", "", &Who::you(&config)).unwrap();
                // the same fact said by an agent without access: already there, so not its line
                write(&config, "quotidien", json!({"page": "Toi", "facts": ["Allergique aux noix"]}));
            }
            write(&config, "quotidien", json!({"page": "Toi", "facts": ["Allergique au pollen"]}));
            let before = kept(&config);
            let answer = |old: &str| fix(&config, "quotidien", "Toi", old, "").replace(old, "X");
            let nobody = answer("diabète");
            for old in ["allergique aux crevettes", "allergique aux arachides", "allergique aux noix", "asthme léger"] {
                assert_eq!(answer(old), nobody, "{old}");
            }
            assert_eq!(kept(&config), before);
            assert_eq!(answer("allergique au pollen"), nobody);
            assert_ne!(kept(&config), before);
        }
    }

    #[test]
    fn two_agents_of_the_same_name_keep_their_own_lines() {
        let (_dir, mut config) = setup();
        config.agents.get_mut("budget").unwrap().display_name = "Vie".into();
        write(&config, "budget", json!({"page": "Toi", "facts": ["Allergique aux noix"]}));
        fix(&config, "quotidien", "Toi", "allergique aux noix", "");
        assert!(kept(&config).contains("noix"));
        fix(&config, "budget", "Toi", "allergique aux noix", "");
        assert!(!kept(&config).contains("noix"));
    }

    /// The health agent's « Toi » is in both parts: one page to it, and it is told what it did.
    #[test]
    fn the_health_agent_corrects_both_parts_of_a_page() {
        let (_dir, config) = setup();
        crate::health::set_enabled(&config, "sante", true).unwrap();
        write(&config, "sante", json!({"page": "Toi", "facts": ["Habite à Lyon", "Allergique aux noix"]}));
        let said = fix(&config, "sante", "Toi", "allergique aux noix", "");
        assert!(said.starts_with("Fixed: Toi (1)."), "{said}");
        let said = fix(&config, "sante", "Toi", "Lyon", "Habite à Nantes");
        assert!(said.starts_with("Fixed: Toi (1).") && !said.contains("erased"), "{said}");
        let now = kept(&config);
        assert!(!now.contains("noix") && !now.contains("Lyon") && now.contains("Habite à Nantes"), "{now}");
    }

    /// « forget » shows the person what is kept apart, « Toi » in both parts or not, and tells an agent without access
    /// nothing: the same answer when nobody keeps it.
    #[test]
    fn forget_shows_the_person_and_tells_the_agent_nothing() {
        for (page_there, health) in [(false, false), (true, false), (false, true), (true, true)] {
            let (_dir, config) = setup();
            crate::health::set_enabled(&config, "sante", health).unwrap();
            if page_there {
                write(&config, "quotidien", json!({"page": "Toi", "facts": ["Habite à Lyon"]}));
            }
            write(&config, "budget", json!({"page": "Toi", "facts": ["Allergique aux noix"]}));
            let ask = |text: &str| write(&config, "quotidien", json!({"page": "Toi", "forget": [text]}));
            assert_eq!(ask("diabète"), forget::UNSEEN);
            assert_eq!(cards(&config), 0);
            assert_eq!(ask("allergique aux noix"), forget::UNSEEN, "{page_there} {health}");
            assert_eq!(cards(&config), 1, "{page_there} {health}: the person sees it");
            // the person confirms: nothing of it is left, in the history either
            let request = forget::Request { texts: vec!["allergique aux noix".into()], page: Some("Toi".into()), private: false };
            let shown = forget::preview(&config, &request, "fr", "", None).unwrap();
            forget::confirm(&config, shown["token"].as_str().unwrap(), "").unwrap().unwrap();
            assert!(!kept(&config).contains("noix"));
            assert!(std::fs::read_dir(history_dir(&config).join("versions")).unwrap().flatten()
                .all(|f| !std::fs::read_to_string(f.path()).unwrap().contains("noix")));
            assert!(matches!(forget::view(&config, &request, "fr", ""), Err(forget::Refused::Nothing)));
            if page_there {
                assert_eq!(ask("Habite à Lyon"), "Shown to the person: they confirm in the app.");
            }
        }
    }

    /// Forgetting on « Toi » leaves « À ranger »'s lines about others.
    #[test]
    fn forget_on_toi_leaves_the_lines_of_others() {
        let (_dir, config) = setup();
        write(&config, "quotidien", json!({"page": "Toi", "facts": ["Habite à Lyon", "Contrôle cardiaque le 9"]}));
        write(&config, "quotidien", json!({"page": "Papa", "kind": "person", "facts": ["Contrôle cardiaque le 9"]}));
        let request = forget::Request { texts: vec!["Contrôle cardiaque le 9".into()], page: Some("Toi".into()), private: false };
        let shown = forget::preview(&config, &request, "fr", "", None).unwrap();
        forget::confirm(&config, shown["token"].as_str().unwrap(), "").unwrap().unwrap();
        let (_, lines) = inbox(&config);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("- Papa : Contrôle cardiaque le 9"), "{lines:?}");
    }

    /// « Papa » in both parts, a task filed for him beside (a subject's page): one page to the person.
    #[test]
    fn a_person_of_both_parts_is_one_page() {
        let (_dir, config) = setup();
        crate::health::set_enabled(&config, "sante", true).unwrap();
        write(&config, "quotidien", json!({"page": "Papa", "kind": "person", "facts": ["Aime le jardinage", "Contrôle cardiaque le 3"]}));
        note_apart(&config, "Papa", &["Asthme léger".into()], &Who::you(&config)).unwrap();
        write(&config, "quotidien", json!({"page": "Papa", "kind": "subject", "facts": ["Allergique aux noix"]}));
        for (old, now) in [("Asthme léger", true), ("Contrôle cardiaque le 3", false), ("Allergique aux noix", false)] {
            fix(&config, "quotidien", "Papa", old, "");
            assert_eq!(kept(&config).contains(old), now, "{old}: {}", kept(&config));
        }
        let ask = |text: &str| write(&config, "quotidien", json!({"page": "Papa", "forget": [text]}));
        assert_eq!((ask("Asthme léger"), cards(&config)), (forget::UNSEEN.to_string(), 1));
    }

    /// The private part names no page to an agent without access (« Several pages: Léa Martin, Léa Petit »).
    #[test]
    fn forget_never_names_the_private_pages() {
        let (_dir, config) = setup();
        crate::health::set_enabled(&config, "sante", true).unwrap();
        for name in ["Léa Martin", "Léa Petit"] {
            write(&config, "sante", json!({"page": name, "kind": "person", "private": true, "facts": ["Asthme léger"]}));
        }
        assert_eq!(write(&config, "quotidien", json!({"page": "Léa", "forget": ["Asthme léger"]})), forget::UNSEEN);
        assert_eq!(cards(&config), 1);
        assert_eq!(write(&config, "quotidien", json!({"page": "Léa", "forget": ["Léa"]})), forget::UNSEEN);
    }

    /// A plain fact: the page's « En bref » says it too, and only a line goes at a time. The answer says what stays.
    #[test]
    fn a_plain_removal_says_what_stays() {
        let (_dir, config) = setup();
        write(&config, "quotidien", json!({"page": "Toi", "facts": ["Joue du violon"], "summary": "Lyonnais, joue du violon."}));
        let said = fix(&config, "quotidien", "Toi", "joue du violon", "");
        assert!(said.contains("Still on it: « Joue du violon »") && said.contains("not erased everywhere"), "{said}");
        let said = fix(&config, "quotidien", "Toi", "joue du violon", "");
        assert!(!said.contains("Still on it") && said.contains("forget shows"), "{said}");
        assert!(!kept(&config).contains("violon"));
    }

    #[test]
    fn a_health_task_or_record_it_added_is_taken_back_too() {
        let (_dir, config) = setup();
        run(&config, "quotidien", TASK, json!({"action": "add", "title": "Prendre rendez-vous chez le cardiologue", "due": "2027-01-04"}));
        run(&config, "quotidien", RECORD, json!({"action": "add", "type": "purchase", "fields": {"item": "Doliprane 500 mg"}}));
        fix(&config, "quotidien", "Tâches", "Prendre rendez-vous chez le cardiologue", "");
        fix(&config, "quotidien", "Achats", "Doliprane", "");
        run(&config, "quotidien", TASK, json!({"action": "add", "title": "Emmener papa à sa prise de sang", "due": "2027-01-04"}));
        fix(&config, "quotidien", "Tâches", "Emmener papa à sa prise de sang", "");
        assert!(inbox(&config).1.is_empty(), "{:?}", inbox(&config));
        // in the private part: ticked by its id, or taken off, by the one who added it only
        crate::health::set_enabled(&config, "sante", true).unwrap();
        let add = |agent: &str, title: &str| {
            run(&config, agent, TASK, json!({"action": "add", "title": title}));
            open_tasks(&config, Part::Health).into_iter().find(|t| t.title == title).unwrap().id
        };
        let (mine, other) = (add("quotidien", "Prise de sang lundi"), add("sante", "Vaccin contre la grippe"));
        let done = |id: &str| run(&config, "quotidien", TASK, json!({"action": "done", "id": id}));
        assert_eq!(done(&other), done("t00000000"));
        assert!(done(&mine).starts_with("Done: Prise de sang lundi."));
        fix(&config, "quotidien", "Tâches", "Vaccin contre la grippe", "");
        fix(&config, "quotidien", "Tâches", "Prise de sang lundi", "");
        let left: Vec<String> = tasks(&config, Part::Health).into_iter().map(|t| t.title).collect();
        assert_eq!(left, ["Vaccin contre la grippe"]);
    }

    /// What the person asked to forget is not written back by a correction, wherever it would go.
    #[test]
    fn a_forgotten_fact_is_not_corrected_back() {
        let (_dir, config) = setup();
        write(&config, "quotidien", json!({"page": "Toi", "facts": ["Allergique aux noix", "Allergique au pollen"]}));
        let request = forget::Request { texts: vec!["Allergique aux noix".into()], page: Some("Toi".into()), private: false };
        let shown = forget::preview(&config, &request, "fr", "", None).unwrap();
        forget::confirm(&config, shown["token"].as_str().unwrap(), "").unwrap().unwrap();
        let said = fix(&config, "quotidien", "Toi", "allergique au pollen", "Allergique aux noix");
        assert!(said.contains(NOT_BACK), "{said}");
        assert!(!kept(&config).contains("noix") && kept(&config).contains("pollen"));
    }

    fn with_health(health: bool) -> (tempfile::TempDir, Config) {
        let (dir, config) = setup();
        crate::health::set_enabled(&config, "sante", health).unwrap();
        (dir, config)
    }

    /// « Oublie pour les noix de cajou » (review of 22/12): the other allergy, whose words are all in it, stays.
    #[test]
    fn a_longer_text_never_takes_the_shorter_fact() {
        for (health, both) in [(false, false), (true, false), (false, true), (true, true)] {
            let (_dir, config) = with_health(health);
            write(&config, "quotidien", json!({"page": "Toi", "facts": ["Allergique aux noix"]}));
            if both {
                write(&config, "quotidien", json!({"page": "Toi", "facts": ["Allergique aux noix de cajou"]}));
            }
            fix(&config, "quotidien", "Toi", "Allergique aux noix de cajou.", "");
            let now = kept(&config);
            assert!(!now.contains("cajou") && now.contains("Allergique aux noix"), "{health} {both}: {now}");
        }
    }

    /// A fact noted for Papa that says « papa », or for someone who has a page, has no prefix in « À ranger »: « Toi »
    /// never takes it, by a correction nor by the person's « Oublier » (review of 22/12).
    #[test]
    fn toi_never_takes_a_line_that_names_someone() {
        for (page, theirs) in [("Papa", "Contrôle cardiaque de papa le 3"), ("Marc", "Contrôle cardiaque de Marc le 3")] {
            let (_dir, config) = with_health(false);
            write(&config, "quotidien", json!({"page": "Marc Dupont", "kind": "person", "facts": ["Aime le vin"]}));
            write(&config, "quotidien", json!({"page": page, "kind": "person", "facts": [theirs]}));
            fix(&config, "quotidien", "Toi", "contrôle cardiaque", "");
            assert!(kept(&config).contains(theirs), "{}", kept(&config));
            write(&config, "quotidien", json!({"page": "Toi", "facts": ["Habite à Lyon", "Contrôle cardiaque le 9"]}));
            fix(&config, "quotidien", "Toi", "contrôle cardiaque", "");
            assert!(kept(&config).contains(theirs) && !kept(&config).contains("le 9"), "{}", kept(&config));
            write(&config, "quotidien", json!({"page": "Toi", "facts": ["Contrôle cardiaque le 9"]}));
            let request = forget::Request { texts: vec!["contrôle cardiaque".into()], page: Some("Toi".into()), private: false };
            let shown = forget::preview(&config, &request, "fr", "", None).unwrap();
            forget::confirm(&config, shown["token"].as_str().unwrap(), "").unwrap().unwrap();
            assert!(kept(&config).contains(theirs) && !kept(&config).contains("le 9"), "{}", kept(&config));
            // said whole, it goes
            fix(&config, "quotidien", "Toi", theirs, "");
            assert!(!kept(&config).contains("cardiaque"), "{}", kept(&config));
        }
    }

    /// One shared « Léa Martin », a private « Léa Petit »: « forget » on « Léa » is answered as without the private page,
    /// and never reaches Marc's same words (review of 22/12).
    #[test]
    fn a_private_namesake_changes_nothing_to_forget() {
        for text in ["Pointure : 36", "Léa"] {
            let seen = [false, true].map(|private| {
                let (_dir, config) = with_health(true);
                for name in ["Léa Martin", "Marc Dupont"] {
                    write(&config, "quotidien", json!({"page": name, "kind": "person", "facts": ["Pointure : 36"]}));
                }
                if private {
                    write(&config, "sante", json!({"page": "Léa Petit", "kind": "person", "private": true, "facts": ["Asthme léger"]}));
                }
                let said = write(&config, "quotidien", json!({"page": "Léa", "forget": [text]}));
                (said, read_state(&config)["cards"][0]["view"].clone())
            });
            assert_eq!(seen[0], seen[1], "{text}");
            assert!(!seen[1].1.to_string().contains("Marc"), "{}", seen[1].1);
        }
    }
}
