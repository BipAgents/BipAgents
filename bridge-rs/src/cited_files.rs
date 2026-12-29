//! Files a reply only cites, made openable (Alex 2026-10-28: an agent wrote « c'est dans /…/notes.md » and the
//! person couldn't open it). When a turn ends (runs.rs for the runs the hub follows, cronwatch.rs for a routine's
//! output: the same places where made_files.rs hands over the files the bridge made), the paths the reply cites are
//! looked for; each one that is a file of that agent's own working folders gets a `MEDIA:` line at the end of the
//! reply, so the apps show a file card. The path's text stays in the reply as the agent wrote it.
//!
//! - **Cited**: an absolute path (`/envoi/notes.md`, `/fichiers/2026-10/…`, `/workspace/out/x.png`, a received
//!   files' folder by its path on this machine), or `~/…` (the sandbox's home, `/root`), with a file extension, on
//!   its own or in backticks (which may hold spaces); never a link's path (`https://…/x.png`), never one on a
//!   `MEDIA:` line.
//! - **Its own folders only** (sent_files.rs `cited_file`): its outbox `/envoi`, its sandbox's `/workspace` and
//!   `/root`, its shared folder and the ones it may read, its received files; never its Hermes profile, a folder
//!   mounted by hand, another agent's folders, nor anything copied out of a container. Opened name by name without
//!   following a link (beneath.rs), a regular file, not secret-looking, a type the apps open, at most the upload limit.
//! - **No duplicate**: a file the reply already hands over with a `MEDIA:` line (by either spelling, `~/x` or
//!   `/root/x`) gets no second one.
//!
//! No Python counterpart (owner group: push-runs).

use std::sync::LazyLock;

use regex::Regex;

use crate::config::{AgentConfig, Config};

/// At most this many cards added to one reply.
const MAX_CARDS: usize = 10;

/// A path in backticks (spaces allowed inside).
static QUOTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`((?:~/|/)[^`\n]{1,400}?\.[A-Za-z0-9]{1,8})`").expect("valid regex"));

/// A bare path: after the start, a space or an opening mark, up to a space or a closing mark.
static BARE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)(?:^|[\s(\[«"'“‘*_>])((?:~/|/)[^\s`"'«»“”‘’<>()\[\]{}|*]{1,400})"#).expect("valid regex")
});

/// Whether `text` may cite a path at all (a quick look before any file is opened).
pub fn may_cite(text: &str) -> bool {
    text.contains('/')
}

/// The path as the bridge looks for it: `~/x` is the sandbox's home, `/root/x`.
fn as_seen(path: &str) -> String {
    match path.strip_prefix("~/") {
        Some(rest) => format!("/root/{rest}"),
        None => path.to_string(),
    }
}

/// The paths `text` cites (its `MEDIA:` lines left out), in order, each once, as the bridge looks for them.
pub fn cited_paths(text: &str) -> Vec<String> {
    let (body, _) = crate::media::extract_media(text);
    let mut out: Vec<String> = Vec::new();
    let mut push = |raw: &str| {
        let path = raw.trim_end_matches(['.', ',', ';', ':', '!', '?', '…']);
        let name = path.rsplit('/').next().unwrap_or_default();
        if path.starts_with("//") || path.contains("/../") || !name.contains('.') || name.ends_with('.') {
            return;
        }
        let seen = as_seen(path);
        if !out.contains(&seen) {
            out.push(seen);
        }
    };
    for caps in QUOTED.captures_iter(&body) {
        push(&caps[1]);
    }
    // a link's path (`https://host/x.png`, `host.fr/x.png`) never starts after a space or an opening mark
    for caps in BARE.captures_iter(&body) {
        push(&caps[1]);
    }
    out
}

/// The files `text` cites that `agent` may hand the person and that it doesn't hand over yet (see the module's rules).
pub fn cited(config: &Config, agent: &AgentConfig, text: &str) -> Vec<String> {
    if !may_cite(text) {
        return Vec::new();
    }
    let carried: Vec<String> = crate::media::extract_media(text).1.iter().map(|p| as_seen(p)).collect();
    let mut out = Vec::new();
    for path in cited_paths(text) {
        if out.len() >= MAX_CARDS {
            break;
        }
        if carried.contains(&path) {
            continue;
        }
        if let Some(size) = crate::sent_files::cited_file(config, agent, &path) {
            tracing::info!(target: "bipbridge::media", agent = %agent.name, path = %path, size = size,
                "a file the agent's words cite, one of its own");
            out.push(path);
        }
    }
    out
}

/// Whether `path` is another agent's file this one only reads (`/lecture/<agent>/…`, or its copy fetched into
/// `/fichiers/partages/<agent>/…`): never handed to the person from a work's hand-back (its holder decides).
pub(crate) fn others(path: &str) -> bool {
    // by components: « /fichiers//partages/… » is the same folder
    let path = std::path::Path::new(path);
    path.starts_with("/lecture") || path.starts_with("/fichiers/partages")
}

/// The files of a finished background work besides the `MEDIA:` lines of its report (Alex 07/12: Wellness's task wrote
/// its report in `/partage`, then said « le rapport est là »; nothing was in the conversation): `(given, left)`. Its
/// agent's own files only (the rules above), never another agent's it reads ([`others`]):
/// - the ones its report cites, wherever they are in its folders (`/partage`, `/envoi`, `/workspace`, `~/…`);
/// - the ones its tool calls name (`calls`: their arguments, a `write_file` path, a shell command) that changed since
///   the work started (`since`, seconds since the epoch): what it wrote, not what it only read.
///
/// `given`: `handed` over with give_file ([`call_texts`]), attached (with a name holding a space, which no `MEDIA:`
/// line can say). `left`: told to the agent, which attaches the ones its person wants (handback.rs `files_rule`; Alex
/// 29/12: five working files, notes and checks, under a message of Wellness's).
pub fn of_work(
    config: &Config,
    agent: &AgentConfig,
    report: &str,
    (handed, calls): &(Vec<String>, Vec<String>),
    since: f64,
) -> (Vec<String>, Vec<String>) {
    let carried: Vec<String> = crate::media::extract_media(report).1.iter().map(|p| as_seen(p)).collect();
    let mut given: Vec<String> = Vec::new();
    for path in handed {
        // where give_file found it, else the copy it kept (a file of its sandbox only)
        let at = crate::sent_files::open_own(config, agent, path).map_or_else(|_| path.clone(), |(at, _)| at);
        if !others(&at) && !carried.contains(&as_seen(&at)) && !given.contains(&at)
            && crate::sent_files::for_media(config, agent, &at).is_ok()
        {
            given.push(at);
        }
    }
    let mut out = cited(config, agent, report);
    out.retain(|p| !others(p) && !given.contains(p));
    // a second of slack: a file system's times may be rounded
    let since = std::time::UNIX_EPOCH + std::time::Duration::from_secs_f64((since - 1.0).max(0.0));
    'calls: for call in calls.iter().filter(|c| may_cite(c)) {
        for path in cited_paths(call) {
            if out.len() >= MAX_CARDS {
                break 'calls;
            }
            if others(&path) || given.contains(&path) || carried.contains(&path) || out.contains(&path) {
                continue;
            }
            let written = crate::sent_files::cited_file_meta(config, agent, &path)
                .and_then(|meta| meta.modified().ok())
                .is_some_and(|at| at >= since);
            if written {
                tracing::info!(target: "bipbridge::media", agent = %agent.name, path = %path,
                    "a file the background work wrote");
                out.push(path);
            }
        }
    }
    let (spaced, left): (Vec<_>, Vec<_>) = out.into_iter().partition(|p| p.contains(char::is_whitespace));
    given.extend(spaced);
    (given, left)
}

/// The files of `left` ([`of_work`]) the report itself cites: attached to the message the bridge writes when the agent
/// says nothing, since nobody then reads its note.
pub fn cited_among(report: &str, left: &[String]) -> Vec<String> {
    let said = cited_paths(report);
    left.iter().filter(|p| said.contains(p)).cloned().collect()
}

/// What the tool calls of a conversation (Hermes' rows, oldest first) were given, for [`of_work`]: the files handed to
/// give_file, and each call's arguments, their texts one per line (a `write_file`'s path and content, a shell command).
pub fn call_texts(rows: &[crate::Dict]) -> (Vec<String>, Vec<String>) {
    use serde_json::Value;
    /// Arguments as the model wrote them: a JSON text (else already an object).
    fn parsed(arguments: &Value) -> Value {
        match arguments {
            Value::String(raw) => serde_json::from_str(raw).unwrap_or_else(|_| arguments.clone()),
            other => other.clone(),
        }
    }
    /// The bridge's `shared_files_write` names its file in the shared folder (`rapport.md`): said as `/partage/…`.
    /// give_file's goes in `handed`.
    fn shared_write(name: &str, arguments: &Value, handed: &mut Vec<String>) -> Option<String> {
        if name.ends_with(crate::give_file::TOOL_NAME) {
            handed.extend(arguments.as_object().map(|a| as_seen(&crate::give_file::path_of(a))));
        }
        if !name.ends_with(crate::sandbox::WRITE) {
            return None;
        }
        let path = arguments.get("path").and_then(Value::as_str)?.trim();
        let path = path.strip_prefix("/partage/").unwrap_or(path).trim_start_matches('/');
        (!path.is_empty()).then(|| format!("/partage/{path}"))
    }
    fn texts(value: &Value, out: &mut Vec<String>, handed: &mut Vec<String>) {
        match value {
            Value::String(s) => out.push(s.clone()),
            Value::Array(items) => items.iter().for_each(|v| texts(v, out, handed)),
            Value::Object(map) => {
                // a call inside a call (Hermes' `tool_call` batch: {"calls": [{"name", "arguments"}]})
                if let (Some(name), Some(arguments)) = (map.get("name").and_then(Value::as_str), map.get("arguments")) {
                    out.extend(shared_write(name, &parsed(arguments), handed));
                }
                map.values().for_each(|v| texts(v, out, handed))
            }
            _ => {}
        }
    }
    let (mut handed, mut out) = (Vec::new(), Vec::new());
    for row in rows {
        let Some(Value::Array(calls)) = row.get("tool_calls") else { continue };
        for call in calls {
            let Some(function) = call.get("function") else { continue };
            let Some(arguments) = function.get("arguments") else { continue };
            let parsed = parsed(arguments);
            let mut found = Vec::new();
            let name = function.get("name").and_then(Value::as_str).unwrap_or_default();
            found.extend(shared_write(name, &parsed, &mut handed));
            texts(&parsed, &mut found, &mut handed);
            if !found.is_empty() {
                out.push(found.join("\n"));
            }
        }
    }
    (handed, out)
}

/// A work's answer shorter than this may only say that its report is written somewhere.
const THIN_REPORT: usize = 400;

/// The text of a written report among `files` (Markdown or plain text) after its path, at most `chars` characters: what
/// the hand-back's message gives when the work's own answer (`said`) only points to it (« c'est dans
/// /partage/rapport.md »): the file it names and is shorter than, else, for a thin answer, the last one written.
pub fn report_text(config: &Config, agent: &AgentConfig, said: &str, files: &[String], chars: usize) -> Option<String> {
    use std::io::Read;
    let length = said.trim().chars().count();
    let named = files.iter().filter(|p| said.contains(p.rsplit('/').next().unwrap_or(p)));
    let (path, text) = named.chain(files.iter().rev().filter(|_| length < THIN_REPORT)).find_map(|path| {
        let lower = path.to_lowercase();
        if ![".md", ".markdown", ".txt"].iter().any(|ext| lower.ends_with(ext)) {
            return None;
        }
        let (_, file) = crate::sent_files::open_working(config, agent, path).ok()?;
        let mut bytes = Vec::new();
        file.take((chars * 4) as u64).read_to_end(&mut bytes).ok()?;
        let text: String = String::from_utf8_lossy(&bytes).trim().chars().take(chars).collect();
        (!text.is_empty() && (length < THIN_REPORT || length < text.chars().count())).then_some((path, text))
    })?;
    (!said.contains(&text)).then(|| format!("{path}:\n{text}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_paths_a_reply_cites() {
        let text = "C'est dans /envoi/notes.md. Et `/fichiers/2026-10/mon devis.pdf`, puis ~/rapport.txt !\n\
            Voir https://exemple.fr/image.png ou exemple.fr/x.png, (/workspace/out/graph.png), « /partage/liste.csv »\n\
            Le dossier /envoi/ et /envoi/sans-extension, /envoi/../secret.txt\n\
            MEDIA:/envoi/deja.pdf";
        assert_eq!(
            cited_paths(text),
            [
                "/fichiers/2026-10/mon devis.pdf",
                "/envoi/notes.md",
                "/root/rapport.txt",
                "/workspace/out/graph.png",
                "/partage/liste.csv",
            ]
        );
        assert!(cited_paths("**/envoi/a.md**").contains(&"/envoi/a.md".to_string()));
        assert!(cited_paths("Rien ici.").is_empty());
    }

    fn setup() -> (tempfile::TempDir, Config, AgentConfig) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k");
        config.outbox.db_path = dir.path().join("data/outbox.db").to_string_lossy().into_owned();
        let mut agent = AgentConfig { name: "vie".into(), ..AgentConfig::default() };
        let uploads = dir.path().join("uploads");
        std::fs::create_dir_all(uploads.join("2026-10")).unwrap();
        agent.upload_dir_host = Some(uploads.to_string_lossy().into_owned());
        agent.upload_dir_container = Some("/fichiers".into());
        agent.shares = "external".into();
        config.agents.insert(agent.name.clone(), agent.clone());
        (dir, config, agent)
    }

    #[test]
    fn only_its_own_files_never_through_a_link() {
        let (dir, mut config, agent) = setup();
        let outbox = crate::agent_files::external_outbox(&config, "vie");
        std::fs::create_dir_all(&outbox).unwrap();
        std::fs::write(outbox.join("notes.md"), b"# Notes").unwrap();
        std::fs::write(outbox.join("auth.json"), b"{}").unwrap();
        std::fs::write(outbox.join("script.sh"), b"x").unwrap();
        std::fs::write(dir.path().join("uploads/2026-10/0123456789ab-devis.pdf"), b"%PDF").unwrap();
        std::fs::write(dir.path().join("secret.txt"), b"no").unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret.txt"), outbox.join("lien.txt")).unwrap();
        std::os::unix::fs::symlink(dir.path(), outbox.join("haut")).unwrap();
        let outside = dir.path().join("secret.txt").to_string_lossy().into_owned();
        let reply = format!(
            "C'est dans /envoi/notes.md et /fichiers/2026-10/0123456789ab-devis.pdf. Pas {outside}, ni \
             /envoi/lien.txt, /envoi/haut/secret.txt, /envoi/auth.json, /envoi/script.sh, /envoi/absent.md, \
             /etc/hosts.txt"
        );
        assert_eq!(cited(&config, &agent, &reply), ["/envoi/notes.md", "/fichiers/2026-10/0123456789ab-devis.pdf"]);
        // already handed over: no second card
        let carried = "Voilà /envoi/notes.md\nMEDIA:/envoi/notes.md";
        assert!(cited(&config, &agent, carried).is_empty());
        // another agent never gets them
        let other = AgentConfig { name: "lea".into(), shares: "external".into(), ..AgentConfig::default() };
        assert!(cited(&config, &other, &reply).is_empty());
        // over the size limit: nothing
        config.limits.upload_max_bytes = 3;
        assert_eq!(cited(&config, &agent, "/envoi/notes.md"), Vec::<String>::new());
    }

    /// Alex 07/12: a background task wrote its report in a file and only said where; the hand-back tells
    /// what it wrote since it started (named in its tool calls) and what its report cites, gives the report's text, and
    /// never another agent's file it reads. Attached at once: only what it handed over (Alex 29/12).
    #[test]
    fn a_works_files_are_the_ones_it_wrote_or_cites_never_another_agents() {
        let (_dir, config, agent) = setup();
        let outbox = crate::agent_files::external_outbox(&config, "vie");
        std::fs::create_dir_all(&outbox).unwrap();
        let started = crate::py::time_time();
        std::fs::write(outbox.join("rapport.md"), "# Sommeil\n- 7 h 10 en moyenne\n").unwrap();
        std::fs::write(outbox.join("vieux.md"), "ancien").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options().write(true).open(outbox.join("vieux.md")).unwrap().set_modified(old).unwrap();
        std::fs::write(outbox.join("cite.pdf"), b"%PDF").unwrap();
        std::fs::write(outbox.join("mon cite.pdf"), b"%PDF").unwrap();
        let shared = crate::shares::share_dir(&config, "vie");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(shared.join("bilan.md"), "# Bilan").unwrap();
        let rows: Vec<crate::Dict> = serde_json::from_value(serde_json::json!([
            {"role": "user", "content": "Fais un rapport"},
            {"role": "assistant", "content": "", "tool_calls": [
                {"function": {"name": "read_file", "arguments": "{\"path\": \"/envoi/vieux.md\"}"}},
                {"function": {"name": "write_file",
                              "arguments": "{\"path\": \"/envoi/rapport.md\", \"content\": \"# Sommeil\\n\"}"}},
                {"function": {"name": "terminal", "arguments": {"command": "cp /lecture/wellness/x.md /tmp/y.md"}}},
                // the bridge's own tool, its path in the shared folder, inside Hermes' batch (lab 07/12)
                {"function": {"name": "tool_call", "arguments": "{\"calls\": [{\"name\": \"mcp__bipagents_files__shared_files_write\", \"arguments\": {\"path\": \"bilan.md\", \"content\": \"# Bilan\"}}]}"}},
            ]},
            {"role": "tool", "content": "ok"},
        ]))
        .unwrap();
        let read = call_texts(&rows);
        let calls = &read.1;
        assert_eq!(calls.len(), 4, "{calls:?}");
        assert!(calls[3].starts_with("/partage/bilan.md\n"), "{calls:?}");
        assert!(calls[1].contains("/envoi/rapport.md") && calls[1].contains("# Sommeil\n"), "{calls:?}");
        let report = "Le rapport est prêt, dans le dossier partagé. Voir aussi /envoi/cite.pdf et /lecture/wellness/x.md.";
        let files = of_work(&config, &agent, report, &read, started);
        // cited first, then written; the file it only read (older than the work) and another agent's: never
        assert_eq!(files, (vec![], ["/envoi/cite.pdf", "/envoi/rapport.md", "/partage/bilan.md"].map(String::from).to_vec()));
        let files = files.1;
        let text = |said: &str, chars| report_text(&config, &agent, said, &files, chars);
        // the last one written, else the one its answer names; a full answer needs none, even when it names one
        // (Alex 29/12)
        assert_eq!(text(report, 6000).as_deref(), Some("/partage/bilan.md:\n# Bilan"));
        assert_eq!(text("Tout est dans rapport.md.", 6000).as_deref(), Some("/envoi/rapport.md:\n# Sommeil\n- 7 h 10 en moyenne"));
        assert_eq!(text("Tout est dans rapport.md.", 9).as_deref(), Some("/envoi/rapport.md:\n# Sommeil"));
        assert_eq!(cited_among(report, &files), ["/envoi/cite.pdf"]);
        let full = format!("{} Contrôle dans /envoi/rapport.md.", "Séance de 45 minutes, allure facile. ".repeat(12));
        assert_eq!(text(&full, 6000), None);
        std::fs::write(outbox.join("rapport.md"), "Une nuit de 7 h 10. ".repeat(60)).unwrap();
        assert!(text(&full, 6000).is_some_and(|t| t.starts_with("/envoi/rapport.md:\nUne nuit")), "an answer that describes it");
        // a file it hands over already (`MEDIA:`): not twice
        let carried = format!("{report}\nMEDIA:/envoi/rapport.md");
        assert_eq!(of_work(&config, &agent, &carried, &read, started).1, ["/envoi/cite.pdf", "/partage/bilan.md"]);
        // handed over with give_file: attached first (its line forgotten in the report), even one it did not write, after
        // ten others, with a space in its name or its `MEDIA:` already there
        let mut written = String::new();
        for n in 0..12 {
            std::fs::write(outbox.join(format!("n{n}.txt")), "x").unwrap();
            written += &format!("/envoi/n{n}.txt ");
        }
        std::fs::write(outbox.join("mon plan.pdf"), b"%PDF").unwrap();
        let give = |path: &str| serde_json::json!({"function": {"name": "mcp__bipagents__give_file", "arguments": {"path": path}}});
        let rows: Vec<crate::Dict> = serde_json::from_value(serde_json::json!([{"role": "assistant", "tool_calls": [
            {"function": {"name": "terminal", "arguments": {"command": written}}},
            give("/envoi/vieux.md"), give("MEDIA:/envoi/cite.pdf"), give("/envoi/mon plan.pdf"), give("/envoi/absent.pdf")]}]))
        .unwrap();
        let (given, left) = of_work(&config, &agent, "Voilà : `/envoi/mon cite.pdf`.", &call_texts(&rows), started);
        assert_eq!(given, ["/envoi/vieux.md", "/envoi/cite.pdf", "/envoi/mon plan.pdf", "/envoi/mon cite.pdf"]);
        assert_eq!(left.len(), MAX_CARDS - 1);
        assert!(others("/lecture/wellness/x.md") && others("/fichiers/partages/wellness/x.md") && !others("/partage/x.md"));
        assert!(others("/fichiers//partages/./wellness/x.md") && !others("/lectures/x.md"));
    }
}
