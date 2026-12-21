//! A conversation as the archive keeps it: Markdown to read (any text editor, Obsidian) and JSON for other software,
//! from the timeline the apps draw (threads/timeline.rs): the person's and the agents' messages, the Boîte's, the
//! approvals answered, the Live calls, the bridge's notices. The agents' work (tool calls, steps, the vault's and the
//! Carnet's lines) is left out, as the apps fold it away.

use std::path::Path;

use chrono::TimeZone;
use chrono_tz::Tz;
use serde_json::{json, Map, Value};

use super::words::Words;
use crate::threads::timeline::Item;

/// The kinds of items the archive keeps.
const KEPT: [&str; 5] = ["message", "boite", "approval", "call", "notice"];

/// An attachment as the archive gives it: its name and where it is in the archive (relative to the conversation's
/// file), or None when the server no longer has it.
#[derive(Debug, Clone)]
pub struct Attached {
    pub name: String,
    pub mime: Option<String>,
    pub size: Option<u64>,
    pub link: Option<String>,
}

/// What one conversation is, for its header.
pub struct Header<'a> {
    pub title: &'a str,
    pub agent: &'a str,
    pub kind: &'a str,
    pub hidden: bool,
    pub id: &'a str,
    pub created_at: &'a str,
}

pub fn kept(item: &Item) -> bool {
    KEPT.contains(&item.kind())
        && !(item.kind() == "message" && item.text().trim().is_empty() && attachments(item).is_empty())
}

pub fn attachments(item: &Item) -> Vec<&Map<String, Value>> {
    item.body
        .get("attachments")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

fn local(at: f64, zone: Tz) -> chrono::DateTime<Tz> {
    let micros = (at * 1e6).round() as i64;
    let utc = chrono::DateTime::<chrono::Utc>::from_timestamp_micros(micros).unwrap_or_default();
    zone.from_utc_datetime(&utc.naive_utc())
}

/// `YYYY-MM-DD` of a time, in the person's zone.
pub fn day(at: f64, zone: Tz) -> String {
    local(at, zone).format("%Y-%m-%d").to_string()
}

fn iso(at: f64) -> String {
    let micros = (at * 1e6).round() as i64;
    chrono::DateTime::<chrono::Utc>::from_timestamp_micros(micros).map(crate::store::iso).unwrap_or_default()
}

/// Who said it.
fn author(item: &Item, agent: &str, w: &Words) -> String {
    match item.kind() {
        "message" => match item.body.get("role").and_then(Value::as_str) {
            // the family's conversation: who wrote it (family_thread.rs `with_by`), « Toi » for the person's own
            Some("person") => match item.body.get("by") {
                Some(by) if by.get("mine").and_then(Value::as_bool) == Some(false) => {
                    by.get("name").and_then(Value::as_str).filter(|n| !n.trim().is_empty()).unwrap_or("?").to_string()
                }
                _ => w.you.to_string(),
            },
            Some("peer") => item
                .body
                .get("from_name")
                .and_then(Value::as_str)
                .or_else(|| item.body.get("from").and_then(Value::as_str))
                .unwrap_or(agent)
                .to_string(),
            _ => agent.to_string(),
        },
        "boite" => format!("{agent} · {}", w.boite),
        "call" => w.call.to_string(),
        _ => String::new(),
    }
}

fn choice_words(choice: Option<&str>, w: &Words) -> &'static str {
    match choice.unwrap_or("") {
        "deny" | "deny_always" | "never" => w.refused,
        "later" | "expired" | "" => w.unanswered,
        _ => w.approved,
    }
}

fn call_minutes(call: &Value) -> Option<i64> {
    let start = call.get("started_at").and_then(Value::as_f64)?;
    let end = call.get("ended_at").and_then(Value::as_f64)?;
    (end > start).then(|| ((end - start) / 60.0).round().max(1.0) as i64)
}

/// A link's target for Markdown: every character a link would stop at, escaped.
pub fn link_target(path: &str) -> String {
    const SET: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS
        .add(b' ')
        .add(b'(')
        .add(b')')
        .add(b'<')
        .add(b'>')
        .add(b'%')
        .add(b'#')
        .add(b'?')
        .add(b'[')
        .add(b']');
    percent_encoding::utf8_percent_encode(path, SET).to_string()
}

/// `to` (an archive name) relative to the folder `from` (an archive folder).
pub fn relative(from: &str, to: &str) -> String {
    let from: Vec<&str> = from.split('/').filter(|p| !p.is_empty()).collect();
    let to: Vec<&str> = to.split('/').filter(|p| !p.is_empty()).collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut out: Vec<&str> = std::iter::repeat_n("..", from.len() - common).collect();
    out.extend(&to[common..]);
    out.join("/")
}

/// The Markdown of a conversation; `attached(item index, attachment index)`: what the archive has of it.
pub fn markdown(
    header: &Header,
    items: &[Item],
    attached: &dyn Fn(usize, usize) -> Option<Attached>,
    zone: Tz,
    w: &Words,
) -> String {
    let mut out = format!("# {}\n\n", header.title.trim());
    let shown: Vec<(usize, &Item)> = items.iter().enumerate().filter(|(_, i)| kept(i)).collect();
    if let (Some((_, first)), Some((_, last))) = (shown.first(), shown.last()) {
        let (a, b) = (local(first.at, zone).format(w.date_format), local(last.at, zone).format(w.date_format));
        out.push_str(&format!("{} · {} {a} {} {b}\n\n", header.agent, w.from_to.0, w.from_to.1));
    } else {
        out.push_str(&format!("{}\n\n", header.agent));
    }
    let mut current_day = String::new();
    for (n, item) in shown {
        let when = local(item.at, zone);
        let today = when.format("%Y-%m-%d").to_string();
        if today != current_day {
            out.push_str(&format!("## {}\n\n", when.format(w.date_format)));
            current_day = today;
        }
        let time = when.format("%H:%M");
        match item.kind() {
            "approval" => {
                let a = item.body.get("approval").cloned().unwrap_or(Value::Null);
                let what = a
                    .get("description")
                    .and_then(Value::as_str)
                    .filter(|d| !d.trim().is_empty())
                    .or_else(|| a.get("command").and_then(Value::as_str))
                    .unwrap_or("")
                    .trim()
                    .replace('\n', " ");
                out.push_str(&format!(
                    "*{} · {time} — {what}*\n\n",
                    choice_words(a.get("choice").and_then(Value::as_str), w)
                ));
            }
            "notice" => {
                let text = item.body.get("notice").and_then(|n| n.get("text")).and_then(Value::as_str).unwrap_or("");
                out.push_str(&format!("*{time} — {}*\n\n", text.trim()));
            }
            "call" => {
                let call = item.body.get("call").cloned().unwrap_or(Value::Null);
                let length = call_minutes(&call).map(|m| format!(" ({m} {})", w.minutes)).unwrap_or_default();
                out.push_str(&format!("**{}** · {time}{length}\n\n", w.call));
            }
            _ => {
                let title = item.body.get("title").and_then(Value::as_str).filter(|t| !t.trim().is_empty());
                let who = author(item, header.agent, w);
                match title {
                    Some(t) if item.kind() == "boite" => out.push_str(&format!("**{who} — {}** · {time}\n", t.trim())),
                    _ => out.push_str(&format!("**{who}** · {time}\n")),
                }
                if let Some(q) = item.body.get("reply_to") {
                    if let (Some(name), Some(words)) = (q["name"].as_str(), q["text"].as_str()) {
                        out.push_str(&format!("> {name} · {words}\n"));
                    }
                }
                if let Some(list) = item.body.get("reactions").and_then(Value::as_array) {
                    for s in list {
                        if let (Some(name), Some(sign)) = (s["name"].as_str(), s["emoji"].as_str()) {
                            out.push_str(&format!("{sign} {name}\n"));
                        }
                    }
                }
                let text = item.text().trim();
                if !text.is_empty() {
                    out.push_str(text);
                    out.push('\n');
                }
                for (k, _) in attachments(item).iter().enumerate() {
                    if let Some(a) = attached(n, k) {
                        match a.link {
                            Some(link) => out.push_str(&format!("- 📎 [{}]({})\n", a.name, link_target(&link))),
                            None => out.push_str(&format!("- 📎 {} ({})\n", a.name, w.not_kept)),
                        }
                    }
                }
                out.push('\n');
            }
        }
    }
    out
}

/// The JSON of a conversation (same items as the Markdown, every field named in English).
pub fn json_of(
    header: &Header,
    items: &[Item],
    attached: &dyn Fn(usize, usize) -> Option<Attached>,
    w: &Words,
) -> Value {
    let messages: Vec<Value> = items
        .iter()
        .enumerate()
        .filter(|(_, i)| kept(i))
        .map(|(n, item)| {
            let mut m = Map::new();
            m.insert("id".into(), json!(item.id));
            m.insert("at".into(), json!(iso(item.at)));
            m.insert("kind".into(), json!(item.kind()));
            match item.kind() {
                "message" | "boite" => {
                    let role = if item.kind() == "boite" {
                        "agent"
                    } else {
                        item.body.get("role").and_then(Value::as_str).unwrap_or("agent")
                    };
                    m.insert("role".into(), json!(role));
                    m.insert("author".into(), json!(author(item, header.agent, w)));
                    if let Some(title) = item.body.get("title").filter(|t| t.is_string()) {
                        m.insert("title".into(), title.clone());
                    }
                    m.insert("text".into(), json!(item.text()));
                    for field in ["reply_to", "reactions"] {
                        if let Some(value) = item.body.get(field) {
                            m.insert(field.into(), value.clone());
                        }
                    }
                    let files: Vec<Value> = attachments(item)
                        .iter()
                        .enumerate()
                        .filter_map(|(k, _)| attached(n, k))
                        .map(|a| json!({"name": a.name, "mime": a.mime, "size": a.size, "file": a.link}))
                        .collect();
                    m.insert("attachments".into(), json!(files));
                }
                "approval" => {
                    let a = item.body.get("approval").cloned().unwrap_or(Value::Null);
                    m.insert(
                        "approval".into(),
                        json!({"description": a.get("description"), "command": a.get("command"),
                                                       "topic": a.get("topic"), "choice": a.get("choice")}),
                    );
                }
                "call" => {
                    let call = item.body.get("call").cloned().unwrap_or(Value::Null);
                    m.insert(
                        "call".into(),
                        json!({"started_at": call.get("started_at"), "ended_at": call.get("ended_at"),
                                                   "minutes": call_minutes(&call)}),
                    );
                }
                "notice" => {
                    let text = item.body.get("notice").and_then(|x| x.get("text")).cloned().unwrap_or(Value::Null);
                    m.insert("text".into(), text);
                }
                _ => {}
            }
            Value::Object(m)
        })
        .collect();
    json!({
        "conversation": {"id": header.id, "title": header.title, "agent": header.agent, "kind": header.kind,
                         "hidden": header.hidden, "created_at": header.created_at},
        "messages": messages,
    })
}

/// A photo's file extension for its type.
pub fn extension_of(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/heic" => "heic",
        _ => "jpg",
    }
}

/// Keys whose values are never written in the archive, wherever they are in a JSON (a last guard: the views written
/// are the apps' own, which hold none).
pub fn scrub(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.retain(|k, _| !secret_key(k));
            for v in map.values_mut() {
                scrub(v);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(scrub),
        _ => {}
    }
}

fn secret_key(key: &str) -> bool {
    let key = key.to_lowercase();
    let last = key.rsplit(['_', '-']).next().unwrap_or(&key);
    [
        "key",
        "keys",
        "token",
        "tokens",
        "password",
        "passwd",
        "secret",
        "secrets",
        "cookie",
        "cookies",
        "authorization",
        "credential",
        "credentials",
        "bearer",
        "pin",
        "cvc",
        "cvv",
    ]
    .contains(&last)
        || key.contains("password")
        || key.contains("api_key")
}

/// A conversation file's name (without extension): its first day and its title.
pub fn base_name(title: &str, first_at: Option<f64>, created_at: &str, zone: Tz) -> String {
    let date = match first_at {
        Some(at) => day(at, zone),
        None => created_at.get(..10).unwrap_or("").to_string(),
    };
    let title = super::plan::clean(title);
    let title: String = title.chars().take(70).collect();
    format!("{date} {}", title.trim()).trim().to_string()
}

/// Folder of an archive name.
pub fn folder_of(name: &str) -> &str {
    Path::new(name).parent().and_then(|p| p.to_str()).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, at: f64, body: Value) -> Item {
        Item {
            id: id.into(),
            pos: (0, 0, 0),
            at,
            turn: String::new(),
            segment: "s".into(),
            row: 1,
            body: body.as_object().cloned().unwrap(),
        }
    }

    #[test]
    fn a_conversation_reads_as_the_app_shows_it() {
        let w = super::super::words::words("fr");
        let zone: Tz = "Europe/Paris".parse().unwrap();
        let items = vec![
            item(
                "m_1",
                1_762_117_081.0,
                json!({"kind": "message", "role": "person", "text": "On part à quelle heure ?",
                "attachments": [{"kind": "image", "name": null}]}),
            ),
            item(
                "m_1.t0",
                1_762_117_082.0,
                json!({"kind": "tool", "tool": {"name": "web_search", "arguments": "{\"q\": \"x\"}"}}),
            ),
            item(
                "m_2",
                1_762_117_089.0,
                json!({"kind": "message", "role": "agent", "text": "Le train de 9 h part de la voie 4.",
                "attachments": [{"kind": "file", "name": "billets.pdf", "path": "/envoi/billets.pdf"}]}),
            ),
            item("o_3", 1_762_200_000.0, json!({"kind": "boite", "title": "Le point", "text": "Rien de neuf."})),
            item(
                "a_4",
                1_762_200_100.0,
                json!({"kind": "approval", "approval": {"description": "Envoyer le mail", "choice": "deny"}}),
            ),
        ];
        let header = Header {
            title: "Discussion",
            agent: "Vie",
            kind: "main",
            hidden: false,
            id: "t_1",
            created_at: "2025-11-02",
        };
        let attached = |n: usize, k: usize| -> Option<Attached> {
            match (n, k) {
                (0, 0) => Some(Attached {
                    name: "photo.jpg".into(),
                    mime: Some("image/jpeg".into()),
                    size: Some(3),
                    link: Some("Pièces jointes/2025-11-02 Discussion/photo.jpg".into()),
                }),
                (2, 0) => Some(Attached { name: "billets.pdf".into(), mime: None, size: None, link: None }),
                _ => None,
            }
        };
        let md = markdown(&header, &items, &attached, zone, w);
        assert!(md.starts_with("# Discussion\n\nVie · du 02/11/2025 au 03/11/2025\n\n## 02/11/2025\n\n"), "{md}");
        assert!(md.contains("**Toi** · 21:58\nOn part à quelle heure ?\n- 📎 [photo.jpg](Pi%C3%A8ces%20jointes/2025-11-02%20Discussion/photo.jpg)\n"), "{md}");
        assert!(
            md.contains(
                "**Vie** · 21:58\nLe train de 9 h part de la voie 4.\n- 📎 billets.pdf (plus sur le serveur)\n"
            ),
            "{md}"
        );
        assert!(md.contains("## 03/11/2025\n\n**Vie · Boîte — Le point** · 21:00\nRien de neuf.\n"), "{md}");
        assert!(md.contains("*Refusé · 21:01 — Envoyer le mail*"), "{md}");
        assert!(!md.contains("web_search"), "the agents' work stays out");
        let j = json_of(&header, &items, &attached, w);
        assert_eq!(j["messages"].as_array().unwrap().len(), 4);
        assert_eq!(j["messages"][0]["role"], "person");
        assert_eq!(j["messages"][0]["attachments"][0]["file"], "Pièces jointes/2025-11-02 Discussion/photo.jpg");
        assert_eq!(j["messages"][1]["attachments"][0]["file"], Value::Null);
        assert_eq!(j["messages"][2]["title"], "Le point");
    }

    #[test]
    fn links_and_names() {
        assert_eq!(
            relative("BipAgents/Agents/Vie/Conversations", "BipAgents/Agents/Vie/Fichiers/Reçus/a.pdf"),
            "../Fichiers/Reçus/a.pdf"
        );
        assert_eq!(relative("A/B", "A/B/c.txt"), "c.txt");
        assert_eq!(
            base_name("Mes/vacances : été", Some(1_762_117_081.0), "", "UTC".parse().unwrap()),
            "2025-11-02 Mes_vacances _ été"
        );
        assert_eq!(base_name("", None, "2026-01-05T10:00:00Z", "UTC".parse().unwrap()), "2026-01-05 _");
    }

    #[test]
    fn no_secret_key_survives() {
        let mut v = json!({"name": "Vie", "hermes_key": "k", "nested": [{"api_key": "x", "Password": "p", "keep": 1}],
                           "token": "t", "mail_password": "m", "monkey": "fine"});
        scrub(&mut v);
        assert_eq!(v, json!({"name": "Vie", "nested": [{"keep": 1}], "monkey": "fine"}));
    }
}
