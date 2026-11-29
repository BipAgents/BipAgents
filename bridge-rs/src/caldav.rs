//! The calendars of a connected mailbox, by CalDAV (decided 2026-10-21): they work when the phone is off. For each
//! mailbox (mailbox.rs) the person may switch « Utiliser aussi son agenda » on: the bridge finds the CalDAV server
//! from the address (a small table of known providers, else RFC 6764's `https://<domain>/.well-known/caldav`, or an
//! address the person gives), logs in with the mailbox's own credentials (an iCloud app-specific password works for
//! both; given only to the server that asks for them, never after a redirect to another host: `Login`), and keeps
//! the calendars it found in the mailbox's encrypted entry. The mailbox's agents then read those calendars through
//! the same `calendar_list` tool as the phone's (each event says its source: « phone », the mailbox's name), and
//! `calendar_add` writes to one of them (a PUT of an iCalendar VEVENT). `calendar_delete` works
//! on their events too; `calendar_update` does not (the person changes them in their calendar app). As for the
//! phone, an agent's write needs no approval of its own: the person chose the agents of that mailbox.
//!
//! Not possible this way: Google Agenda (its CalDAV needs Google's own sign-in, a « sensitive » scope Google must
//! verify) and Outlook / Microsoft 365 (no CalDAV). For those, the person shares their phone's calendar.
//! Not done: DNS SRV discovery (`_caldavs._tcp`, RFC 6764 §3): the well-known address covers the providers seen.
//!
//! The credentials never leave the mailbox's entry (Fernet-encrypted); no agent sees them. The XML of WebDAV and the
//! iCalendar text are read and written by the small parsers below (no new crate).
//!
//!     PATCH /v1/mail/accounts/{id}   {calendar: bool, calendar_url?}   (mailbox.rs: found and tried first)
//!
//! No Python counterpart (owner group: tools-knowledge).

use std::time::Duration;

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::{json, Value};

use crate::calendar::Moment;
use crate::config::Config;
use crate::tools_knowledge::{self as tk, tool_text};
use crate::{py, Dict};

pub const TIMEOUT: u64 = 20;
/// What the app says for Gmail and Outlook (in its own words, translated there).
pub const NOT_POSSIBLE: &str = "Google and Microsoft calendars can't be reached this way: share the phone's calendar \
instead (with the account added in the phone's settings).";

/// A calendar found on a mailbox's CalDAV server.
#[derive(Debug, Clone, PartialEq)]
pub struct DavCalendar {
    pub href: String,
    pub title: String,
    pub color: Option<String>,
}

/// A mailbox whose calendars an agent may use.
#[derive(Debug, Clone)]
pub struct Source {
    pub account: String,
    pub label: String,
    pub username: String,
    pub password: String,
    pub calendars: Vec<DavCalendar>,
}

impl Source {
    fn calendar_id(&self, calendar: &DavCalendar) -> String {
        format!("mail:{}:{}", self.account, calendar.href)
    }
}

fn text(account: &Dict, key: &str) -> String {
    account.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// The `calendar` entry kept in a mailbox (`{url, calendars: [{href, title, color}]}`), as calendars.
pub fn calendars_of(account: &Dict) -> Option<Vec<DavCalendar>> {
    let entry = account.get("calendar")?.as_object()?;
    Some(
        entry
            .get("calendars")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|c| {
                        Some(DavCalendar {
                            href: c.get("href")?.as_str()?.to_string(),
                            title: c.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
                            color: c.get("color").and_then(Value::as_str).map(str::to_string),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default(),
    )
}

/// The entry kept for calendars found at `url`.
pub fn entry(url: &str, calendars: &[DavCalendar]) -> Value {
    let listed: Vec<Value> =
        calendars.iter().map(|c| json!({"href": c.href, "title": c.title, "color": c.color})).collect();
    json!({"url": url, "calendars": listed})
}

/// The mailboxes of `agent` with their calendar on.
pub fn sources(config: &Config, agent: &str) -> Vec<Source> {
    let Ok(accounts) = crate::mailbox::of(config).of_agent(agent) else { return Vec::new() };
    accounts
        .iter()
        .filter_map(|a| {
            let calendars = calendars_of(a)?;
            Some(Source {
                account: text(a, "id"),
                label: text(a, "label"),
                username: text(a, "username"),
                password: text(a, "password"),
                calendars,
            })
        })
        .collect()
}

/// Whether `agent` reads a mailbox's calendar.
pub fn shared_with(config: &Config, agent: &str) -> bool {
    !sources(config, agent).is_empty()
}

// -- WebDAV's XML ------------------------------------------------------------------------------------------------------

/// An XML element: its local name (the namespace prefix dropped), its attributes, children and text.
#[derive(Debug, Default, Clone)]
pub struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    pub text: String,
}

impl Node {
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    /// Every descendant named `name`, depth first.
    pub fn all<'a>(&'a self, name: &str, out: &mut Vec<&'a Node>) {
        for c in &self.children {
            if c.name == name {
                out.push(c);
            }
            c.all(name, out);
        }
    }

    pub fn find(&self, name: &str) -> Option<&Node> {
        let mut found = Vec::new();
        self.all(name, &mut found);
        found.into_iter().next()
    }

    /// The text of the first `name` below, trimmed.
    pub fn text_of(&self, name: &str) -> Option<String> {
        self.find(name).map(|n| n.text.trim().to_string()).filter(|t| !t.is_empty())
    }
}

pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") || e.starts_with("#X") => {
                u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32)
            }
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn local_name(name: &str) -> String {
    name.rsplit(':').next().unwrap_or(name).to_string()
}

/// A tolerant reader for WebDAV answers: elements, attributes, text and CDATA; comments and declarations skipped.
pub fn parse_xml(input: &str) -> Node {
    let mut stack: Vec<Node> = vec![Node { name: "#root".into(), ..Node::default() }];
    let mut rest = input;
    while !rest.is_empty() {
        let Some(at) = rest.find('<') else {
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&unescape(rest));
            }
            break;
        };
        if at > 0 {
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&unescape(&rest[..at]));
            }
        }
        rest = &rest[at..];
        if let Some(body) = rest.strip_prefix("<![CDATA[") {
            let end = body.find("]]>").unwrap_or(body.len());
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&body[..end]);
            }
            rest = body.get(end + 3..).unwrap_or("");
            continue;
        }
        if rest.starts_with("<!--") {
            rest = rest.find("-->").map(|e| &rest[e + 3..]).unwrap_or("");
            continue;
        }
        if rest.starts_with("<?") || rest.starts_with("<!") {
            rest = rest.find('>').map(|e| &rest[e + 1..]).unwrap_or("");
            continue;
        }
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        if let Some(closing) = tag.strip_prefix('/') {
            let name = local_name(closing.trim());
            // Close up to the matching element (a stray closing tag is ignored).
            if let Some(pos) = stack.iter().rposition(|n| n.name == name) {
                while stack.len() > pos.max(1) {
                    let node = stack.pop().unwrap_or_default();
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(node);
                    }
                }
            }
            continue;
        }
        let self_closing = tag.ends_with('/');
        let tag = tag.trim_end_matches('/');
        let mut parts = tag.splitn(2, char::is_whitespace);
        let name = local_name(parts.next().unwrap_or(""));
        let attrs = parse_attrs(parts.next().unwrap_or(""));
        let node = Node { name, attrs, ..Node::default() };
        if self_closing {
            if let Some(top) = stack.last_mut() {
                top.children.push(node);
            }
        } else {
            stack.push(node);
        }
    }
    while stack.len() > 1 {
        let node = stack.pop().unwrap_or_default();
        if let Some(parent) = stack.last_mut() {
            parent.children.push(node);
        }
    }
    stack.pop().unwrap_or_default()
}

fn parse_attrs(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while let Some(eq) = rest.find('=') {
        let name = local_name(rest[..eq].trim());
        let after = rest[eq + 1..].trim_start();
        let Some(quote) = after.chars().next().filter(|c| *c == '"' || *c == '\'') else { break };
        let body = &after[1..];
        let end = body.find(quote).unwrap_or(body.len());
        out.push((name, unescape(&body[..end])));
        rest = body.get(end + 1..).unwrap_or("").trim_start();
    }
    out
}

// -- iCalendar ---------------------------------------------------------------------------------------------------------

/// One VEVENT's properties: (name, parameters, value), lines unfolded.
fn vevents(ics: &str) -> Vec<Vec<(String, String, String)>> {
    let unfolded = ics.replace("\r\n", "\n").replace("\n ", "").replace("\n\t", "");
    let mut events = Vec::new();
    let mut current: Option<Vec<(String, String, String)>> = None;
    let mut depth = 0;
    for line in unfolded.lines() {
        let upper = line.trim().to_ascii_uppercase();
        if upper == "BEGIN:VEVENT" {
            current = Some(Vec::new());
            depth = 0;
            continue;
        }
        if upper == "END:VEVENT" {
            if let Some(event) = current.take() {
                events.push(event);
            }
            continue;
        }
        let Some(event) = current.as_mut() else { continue };
        // A VALARM inside the event: not the event's own properties.
        if upper.starts_with("BEGIN:") {
            depth += 1;
            continue;
        }
        if upper.starts_with("END:") {
            depth -= 1;
            continue;
        }
        if depth > 0 {
            continue;
        }
        let Some(colon) = value_colon(line) else { continue };
        let (head, value) = (&line[..colon], &line[colon + 1..]);
        let (name, params) = match head.find(';') {
            Some(semi) => (&head[..semi], &head[semi + 1..]),
            None => (head, ""),
        };
        event.push((name.to_ascii_uppercase(), params.to_string(), value.to_string()));
    }
    events
}

/// The colon that ends a property's name and parameters (a quoted parameter may hold one).
fn value_colon(line: &str) -> Option<usize> {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => return Some(i),
            _ => {}
        }
    }
    None
}

fn ics_unescape(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn ics_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace("\r\n", "\\n").replace('\n', "\\n")
}

/// An iCalendar moment as the calendar copy writes them: a day, a UTC time in the bridge's local offset, or a local
/// (floating or TZID) time as written (taken as the person's own time).
fn ics_moment(params: &str, value: &str) -> Option<(String, bool)> {
    let value = value.trim();
    if params.to_ascii_uppercase().contains("VALUE=DATE") && !params.to_ascii_uppercase().contains("DATE-TIME")
        || value.len() == 8
    {
        let day = NaiveDate::parse_from_str(value, "%Y%m%d").ok()?;
        return Some((day.format("%Y-%m-%d").to_string(), true));
    }
    if let Some(utc) = value.strip_suffix('Z') {
        let naive = NaiveDateTime::parse_from_str(utc, "%Y%m%dT%H%M%S").ok()?;
        let local = Utc.from_utc_datetime(&naive).with_timezone(&Local);
        return Some((local.fixed_offset().to_rfc3339(), false));
    }
    let naive = NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S").ok()?;
    Some((naive.format("%Y-%m-%dT%H:%M:%S").to_string(), false))
}

/// `P1D`, `PT1H30M`, `P2W`: minutes.
fn duration_minutes(value: &str) -> Option<i64> {
    let value = value.trim().trim_start_matches('+');
    let body = value.strip_prefix('P')?;
    let mut minutes = 0i64;
    let mut number = String::new();
    let mut in_time = false;
    for c in body.chars() {
        match c {
            'T' => in_time = true,
            '0'..='9' => number.push(c),
            unit => {
                let n: i64 = number.parse().ok()?;
                number.clear();
                minutes += match (unit, in_time) {
                    ('W', _) => n * 7 * 1440,
                    ('D', _) => n * 1440,
                    ('H', true) => n * 60,
                    ('M', true) => n,
                    ('S', true) => n / 60,
                    _ => return None,
                };
            }
        }
    }
    Some(minutes)
}

/// The events of an iCalendar text, in the calendar copy's shape (`calendar` and `id` left to the caller).
pub fn read_ics(ics: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for props in vevents(ics) {
        let get = |name: &str| props.iter().find(|(n, _, _)| n == name);
        let Some((start, all_day)) = get("DTSTART").and_then(|(_, p, v)| ics_moment(p, v)) else { continue };
        let mut end = get("DTEND").and_then(|(_, p, v)| ics_moment(p, v)).map(|(e, _)| e);
        if end.is_none() {
            if let (Some(minutes), Some(moment)) =
                (get("DURATION").and_then(|(_, _, v)| duration_minutes(v)), Moment::parse(&start))
            {
                end = Some(moment.plus(minutes).write());
            }
        }
        let mut end = end.unwrap_or_else(|| start.clone());
        if all_day {
            // iCalendar's end of an all-day event is the day after its last one.
            if let (Ok(first), Ok(next)) =
                (NaiveDate::parse_from_str(&start, "%Y-%m-%d"), NaiveDate::parse_from_str(&end, "%Y-%m-%d"))
            {
                end = (next - chrono::Duration::days(1)).max(first).format("%Y-%m-%d").to_string();
            }
        }
        let field = |name: &str| get(name).map(|(_, _, v)| ics_unescape(v)).unwrap_or_default();
        let mut event = json!({"uid": field("UID"), "title": tk::head(&field("SUMMARY"), 1000), "start": start, "end": end,
                               "all_day": all_day});
        let location = field("LOCATION");
        if !location.is_empty() {
            event["location"] = json!(tk::head(&location, 500));
        }
        let notes = field("DESCRIPTION");
        if !notes.is_empty() {
            event["notes"] = json!(tk::head(&notes, 4000));
        }
        if get("RRULE").is_some() || get("RECURRENCE-ID").is_some() {
            event["recurring"] = json!(true);
        }
        out.push(event);
    }
    out
}

fn ics_time(moment: Moment) -> (String, String) {
    match moment {
        Moment::Day(day) => (";VALUE=DATE".into(), day.format("%Y%m%d").to_string()),
        Moment::Local(local) => {
            let at = Local.from_local_datetime(&local).earliest().map(|l| l.with_timezone(&Utc));
            match at {
                Some(utc) => (String::new(), utc.format("%Y%m%dT%H%M%SZ").to_string()),
                None => (String::new(), local.format("%Y%m%dT%H%M%S").to_string()),
            }
        }
        Moment::Zoned(zoned) => (String::new(), zoned.with_timezone(&Utc).format("%Y%m%dT%H%M%SZ").to_string()),
    }
}

/// A new event (calendar::new_event's arguments) as an iCalendar text.
pub fn write_ics(uid: &str, event: &Value, now: DateTime<Utc>) -> Option<String> {
    let get = |k: &str| event.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let start = Moment::parse(&get("start"))?;
    let mut end = Moment::parse(&get("end")).unwrap_or(start);
    if let (Moment::Day(_), Moment::Day(_)) = (start, end) {
        end = end.plus(1440); // the day after the last one
    }
    let (start_params, start_value) = ics_time(start);
    let (end_params, end_value) = ics_time(end);
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".into(),
        "PRODID:-//BipAgents//bridge//EN".into(),
        "BEGIN:VEVENT".into(),
        format!("UID:{uid}"),
        format!("DTSTAMP:{}", now.format("%Y%m%dT%H%M%SZ")),
        format!("DTSTART{start_params}:{start_value}"),
        format!("DTEND{end_params}:{end_value}"),
        format!("SUMMARY:{}", ics_escape(&get("title"))),
    ];
    if !get("location").is_empty() {
        lines.push(format!("LOCATION:{}", ics_escape(&get("location"))));
    }
    if !get("notes").is_empty() {
        lines.push(format!("DESCRIPTION:{}", ics_escape(&get("notes"))));
    }
    lines.extend(["END:VEVENT".to_string(), "END:VCALENDAR".into()]);
    Some(lines.iter().map(|l| fold(l)).collect::<Vec<_>>().join("\r\n") + "\r\n")
}

/// Lines longer than 75 octets folded (RFC 5545 §3.1), on character boundaries.
fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut width = 0;
    for c in line.chars() {
        if width + c.len_utf8() > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += c.len_utf8();
    }
    out
}

// -- HTTP --------------------------------------------------------------------------------------------------------------

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(TIMEOUT))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default()
}

/// Plain http only to this machine (a CalDAV server of one's own, the tests); https elsewhere.
pub fn allowed_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else { return false };
    match parsed.scheme() {
        "https" => true,
        "http" => matches!(parsed.host_str(), Some("127.0.0.1") | Some("localhost") | Some("[::1]") | Some("::1")),
        _ => false,
    }
}

/// This machine or a private network: a loopback, private, shared (100.64/10: Tailscale's), link-local, unspecified
/// or broadcast address, `localhost` and the names under it, a name without a dot or under `.local`. In IPv6 also
/// unique local (fc00::/7), site-local (fec0::/10), and an IPv4 one written inside (review 2 of bridge-money-sec-1-2,
/// 29/11): mapped (`::ffff:127.0.0.1`), compatible (`::127.0.0.1`), or behind NAT64's well-known prefix
/// (`64:ff9b::192.168.1.1`: a home router's NAT64 sends it on to 192.168.1.1); and NAT64's local-use prefix
/// (64:ff9b:1::/48).
fn private(url: &url::Url) -> bool {
    fn v4(ip: std::net::Ipv4Addr) -> bool {
        let [a, b, ..] = ip.octets();
        ip.is_loopback()
            || ip.is_private()
            || ip.is_link_local()
            || ip.is_unspecified()
            || ip.is_broadcast()
            || a == 0
            || (a == 100 && (b & 0xc0) == 64)
    }
    match url.host() {
        Some(url::Host::Ipv4(ip)) => v4(ip),
        Some(url::Host::Ipv6(ip)) => {
            let s = ip.segments();
            let nat64 = std::net::Ipv4Addr::from((u32::from(s[6]) << 16) | u32::from(s[7]));
            ip.is_loopback()
                || ip.is_unspecified()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[0] & 0xffc0) == 0xfec0
                || ip.to_ipv4().is_some_and(v4)
                || (s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] && v4(nat64))
                || s[..3] == [0x64, 0xff9b, 1]
        }
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost") || name.ends_with(".local") || !name.contains('.')
        }
        None => true,
    }
}

/// Where the mailbox's login goes (review of bridge-money-sec-1-2, 29/11, m10: it followed every redirect, to any https
/// host and to this machine, and a discovery gave it at once to the mail domain's web site). Only to an origin
/// (scheme, host, port) it is given for: a calendar's own address (`at`), or in a discovery (`on_ask`) a server that
/// asks for it (a 401), the first one, or one that a server logged in to named (iCloud keeps the calendars on
/// `pNN-caldav.icloud.com`, which `caldav.icloud.com` names), or the start of a discovery nobody had to guess
/// (`wanting`: the address the person gave, a known provider's) whenever it needs it. Never after a redirect to
/// another origin; and no redirect, nor an address an answer names, leads from elsewhere to this machine or a private
/// network.
struct Login<'a> {
    user: &'a str,
    password: &'a str,
    /// The origins it is sent to.
    given: Vec<url::Origin>,
    /// A discovery: given only when a server asks for it.
    discovery: bool,
    /// The origins a server logged in to named: given there when they ask.
    named: Vec<url::Origin>,
    /// The origin of a discovery's start nobody had to guess (`wanting`).
    wanted: Option<url::Origin>,
}

impl<'a> Login<'a> {
    /// For a calendar's own address (the listing, an event added, read or deleted): sent there, and nowhere else.
    fn at(url: &str, user: &'a str, password: &'a str) -> Login<'a> {
        let given = url::Url::parse(url).map(|u| vec![u.origin()]).unwrap_or_default();
        Login { user, password, given, discovery: false, named: Vec::new(), wanted: None }
    }

    /// For a discovery: given to no server until one asks for it.
    fn on_ask(user: &'a str, password: &'a str) -> Login<'a> {
        Login { user, password, given: Vec::new(), discovery: true, named: Vec::new(), wanted: None }
    }

    /// A discovery from `start`, a destination wanted: the address the person gave, or a known provider's where it
    /// says to start (`provider`), never one guessed from the mail's domain. Its server gets the login whenever it
    /// needs it: when it asks for it, and also when it answers without it neither a success nor a redirect (review 2 of
    /// bridge-money-sec-1-2, 29/11, m10-a: Fastmail's root answers a 404 without it, Zoho's a 501; nobody asked, the
    /// discovery found nothing). Not with the first request: a start that sends elsewhere first (RFC 6764, the person's
    /// own domain) keeps the rule of a guessed one, the login only to the server that asks for it.
    fn wanting(mut self, start: &str) -> Login<'a> {
        self.wanted = url::Url::parse(start).ok().map(|u| u.origin());
        self
    }

    fn sent_to(&self, url: &url::Url) -> bool {
        self.given.contains(&url.origin())
    }

    /// `here` asks for the login (a 401): whether it gets it now.
    fn asked(&mut self, here: &url::Url) -> bool {
        let origin = here.origin();
        let take = self.discovery
            && !self.given.contains(&origin)
            && (self.given.is_empty() || self.named.contains(&origin));
        if take {
            self.given.push(origin);
        }
        take
    }

    /// `here` answered without the login neither a success nor a redirect: whether it gets it now (the start nobody
    /// had to guess, `wanting`).
    fn needed(&mut self, here: &url::Url) -> bool {
        let origin = here.origin();
        let take = self.discovery && !self.given.contains(&origin) && self.wanted.as_ref() == Some(&origin);
        if take {
            self.given.push(origin);
        }
        take
    }

    /// Whether `to` may be asked after `from`: a redirect (`named` false), or an address `from`'s answer names. Another
    /// host named only by a server logged in to (review 2 of bridge-money-sec-1-2, 29/11, m10-b: one named by a server
    /// that never had the login went through as a redirect, and got the login when it asked, no server having it yet).
    fn goes(&mut self, from: &url::Url, to: &url::Url, named: bool) -> Result<(), String> {
        if !allowed_url(to.as_str()) {
            return Err(format!("{to}: not an https address"));
        }
        if to.origin() == from.origin() {
            return Ok(());
        }
        let host = to.host_str().unwrap_or("").to_string();
        if private(to) && !private(from) {
            return Err(format!("the server sends to {host}, this machine or a private network: not followed"));
        }
        if named {
            if !self.sent_to(from) {
                return Err(format!("a server not logged in names another host ({host}): not followed"));
            }
            // its principal or its calendars' home, named by a server logged in to: the login goes there if it asks
            self.named.push(to.origin());
            return Ok(());
        }
        if self.discovery && self.given.is_empty() {
            // no server has the login yet: RFC 6764's well-known address of the domain sends to its provider
            return Ok(());
        }
        Err(format!("the server sends to another host ({host}): not followed, the login stays with the calendar's server"))
    }

    /// The address `name` holds in a discovery's answer (current-user-principal, calendar-home-set), made absolute,
    /// when it may be asked (`goes`). None: the answer names none.
    fn named_in(&mut self, answer: &Answer, name: &str) -> Result<Option<String>, String> {
        let Some(href) = href_in(answer, name) else { return Ok(None) };
        let (Ok(from), Ok(to)) = (url::Url::parse(&answer.url), url::Url::parse(&href)) else { return Ok(None) };
        self.goes(&from, &to, true)?;
        Ok(Some(href))
    }

    /// The calendars on a server that took the login: the listing and `calendar_add` send it to them later.
    fn kept(&self, calendars: Vec<DavCalendar>) -> Vec<DavCalendar> {
        calendars.into_iter().filter(|c| url::Url::parse(&c.href).is_ok_and(|u| self.sent_to(&u))).collect()
    }
}

struct Answer {
    status: u16,
    body: String,
    url: String,
}

/// A WebDAV request on a calendar's own address with the mailbox's login, its redirects on the same origin followed
/// (same method, at most 5); one to another origin is an Err, nothing sent there (m10).
async fn dav(
    method: &str,
    url: &str,
    user: &str,
    password: &str,
    depth: Option<&str>,
    body: Option<String>,
    headers: &[(&str, &str)],
) -> Result<Answer, String> {
    dav_hops(method, url, &mut Login::at(url, user, password), depth, body, headers, 5).await
}

/// A WebDAV request on one event's own address that never follows a redirect: what its card reads and its DELETE
/// (review of fix-agent-bypasses, 26/11: followed with the same method and the mailbox's login, a redirect could show
/// one event on the card and send the DELETE elsewhere, a file of the same server included). A redirect is an Err:
/// nothing read, nothing deleted.
async fn dav_here(method: &str, url: &str, user: &str, password: &str) -> Result<Answer, String> {
    dav_hops(method, url, &mut Login::at(url, user, password), None, None, &[], 0).await
}

/// One request, with the login or without it.
async fn send(
    http: &reqwest::Client,
    method: &str,
    url: &url::Url,
    login: Option<(&str, &str)>,
    depth: Option<&str>,
    body: Option<&str>,
    headers: &[(&str, &str)],
) -> Result<reqwest::Response, String> {
    let verb = reqwest::Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?;
    let mut request = http.request(verb, url.as_str());
    if let Some((user, password)) = login {
        request = request.basic_auth(user, Some(password));
    }
    if let Some(depth) = depth {
        request = request.header("Depth", depth);
    }
    for (k, v) in headers {
        request = request.header(*k, *v);
    }
    if let Some(body) = body {
        let kind = if method == "PUT" { "text/calendar; charset=utf-8" } else { "application/xml; charset=utf-8" };
        request = request.header("Content-Type", kind).body(body.to_string());
    }
    request.send().await.map_err(|e| {
        let host = url.host_str().unwrap_or_default();
        if e.is_timeout() {
            format!("{host} doesn't answer (timeout)")
        } else {
            format!("{host} doesn't answer")
        }
    })
}

/// `dav`, at most `redirects` redirects followed, the login sent only where `login` says (`Login`). « See other »
/// (303) names something to read, never where to write: followed only by a read.
async fn dav_hops(
    method: &str,
    url: &str,
    login: &mut Login<'_>,
    depth: Option<&str>,
    body: Option<String>,
    headers: &[(&str, &str)],
    redirects: usize,
) -> Result<Answer, String> {
    let http = client();
    let mut url = match url::Url::parse(url) {
        Ok(parsed) if allowed_url(url) => parsed,
        _ => return Err(format!("{url}: not an https address")),
    };
    for hop in 0..=redirects {
        let with = login.sent_to(&url);
        let pair = (login.user, login.password);
        let mut answer = send(&http, method, &url, with.then_some(pair), depth, body.as_deref(), headers).await?;
        let mut status = answer.status().as_u16();
        if !with {
            // asked for (a 401): given if `asked` says so; a discovery's start nobody had to guess also gets it when
            // it answers without it neither a success nor a redirect (`wanting`, m10-a)
            let give = match status {
                401 => login.asked(&url),
                200..=399 => false,
                _ => login.needed(&url),
            };
            if status == 401 && !give {
                return Err(format!("{} asks for the mailbox's login: not given there", url.host_str().unwrap_or("")));
            }
            if give {
                answer = send(&http, method, &url, Some(pair), depth, body.as_deref(), headers).await?;
                status = answer.status().as_u16();
            }
        }
        if (300..400).contains(&status) {
            if hop == redirects {
                return Err(if redirects == 0 {
                    "the server sends this address elsewhere (a redirect, not followed): nothing done".into()
                } else {
                    "too many redirects".into()
                });
            }
            if status == 303 && !["GET", "HEAD", "PROPFIND", "REPORT"].contains(&method) {
                return Err("the server answered « see other »: not followed, nothing sent elsewhere".into());
            }
            let next = answer.headers().get("location").and_then(|l| l.to_str().ok()).and_then(|l| url.join(l).ok());
            let Some(next) = next else {
                return Err("a redirect without an address".into());
            };
            login.goes(&url, &next, false)?;
            url = next;
            continue;
        }
        let body = answer.text().await.unwrap_or_default();
        return Ok(Answer { status, body, url: url.to_string() });
    }
    Err("too many redirects".into())
}

fn join(base: &str, href: &str) -> String {
    url::Url::parse(base).and_then(|b| b.join(href)).map(|u| u.to_string()).unwrap_or_else(|_| href.to_string())
}

fn refused(status: u16) -> Option<String> {
    match status {
        401 | 403 => Some("login refused (iCloud and others: an app-specific password, the same as the mail's)".into()),
        _ => None,
    }
}

// -- discovery ---------------------------------------------------------------------------------------------------------

/// The known providers (their mail domains, their IMAP hosts) and where their calendar server starts, as each documents
/// it (checked 29/11/2026, review 2 of bridge-money-sec-1-2, m10-a). Each answers a PROPFIND there without the login
/// with a 401 asking for it (Basic): Fastmail's root answers a 404 and Zoho's a 501, so those two start at the DAV
/// root Fastmail's paths are under (`/dav/principals/user/…`) and the well-known address Zoho gives.
const PROVIDERS: &[(&[&str], &str)] = &[
    (&["icloud.com", "me.com", "mac.com", "imap.mail.me.com"], "https://caldav.icloud.com/"),
    (&["fastmail.com", "fastmail.fm", "imap.fastmail.com"], "https://caldav.fastmail.com/dav/"),
    (&["ik.me", "etik.com", "ikmail.com", "mail.infomaniak.com"], "https://sync.infomaniak.com/"),
    (&["zoho.eu", "zohomail.eu", "imap.zoho.eu", "imappro.zoho.eu"], "https://calendar.zoho.eu/.well-known/caldav"),
    (
        &["zoho.com", "zohomail.com", "imap.zoho.com", "imappro.zoho.com"],
        "https://calendar.zoho.com/.well-known/caldav",
    ),
    (
        &["posteo.de", "posteo.net", "posteo.eu", "posteo.org", "posteo.at", "posteo.ch", "posteo.be"],
        "https://posteo.de:8443/",
    ),
    (&["mailbox.org", "imap.mailbox.org"], "https://dav.mailbox.org/"),
];

/// An address's domain and its mailbox's IMAP host, as `candidates` reads them.
fn domain_and_host(username: &str, host: &str) -> (String, String) {
    (username.rsplit('@').next().unwrap_or("").trim().to_ascii_lowercase(), host.trim().to_ascii_lowercase())
}

/// Where a known provider's calendar server starts for an address (or its mailbox's IMAP host): a destination wanted
/// (`Login::wanting`), not a guess.
fn provider(username: &str, host: &str) -> Option<&'static str> {
    let (domain, host) = domain_and_host(username, host);
    PROVIDERS
        .iter()
        .find(|(names, _)| names.contains(&domain.as_str()) || names.contains(&host.as_str()))
        .map(|(_, url)| *url)
}

/// Where to start for an address (and the mailbox's IMAP host): known providers, then the well-known addresses.
/// Err: a provider whose calendar can't be reached this way.
pub fn candidates(username: &str, host: &str) -> Result<Vec<String>, String> {
    let (domain, host) = domain_and_host(username, host);
    let google = ["gmail.com", "googlemail.com"];
    let microsoft = ["outlook.com", "hotmail.com", "hotmail.fr", "live.com", "live.fr", "msn.com", "outlook.fr"];
    if google.contains(&domain.as_str())
        || microsoft.contains(&domain.as_str())
        || host.ends_with("gmail.com")
        || host.ends_with("office365.com")
        || host.ends_with("outlook.com")
    {
        return Err(NOT_POSSIBLE.into());
    }
    if let Some(url) = provider(&domain, &host) {
        return Ok(vec![url.to_string()]);
    }
    let mut out = Vec::new();
    let mut add_domain = |d: &str| {
        if d.contains('.') && !["localhost", "127.0.0.1"].contains(&d) {
            for url in [format!("https://{d}/.well-known/caldav"), format!("https://{d}/remote.php/dav/")] {
                if !out.contains(&url) {
                    out.push(url);
                }
            }
        }
    };
    add_domain(&domain);
    // The IMAP host's own domain (imap.example.org → example.org), for a provider that hosts the mail elsewhere.
    let host_domain =
        host.split_once('.').filter(|(first, _)| ["imap", "mail", "ssl0"].contains(first)).map(|(_, d)| d);
    if let Some(d) = host_domain {
        add_domain(d);
    }
    Ok(out)
}

const PRINCIPAL: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:current-user-principal/></d:prop></d:propfind>"#;
const HOME: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-home-set/></d:prop></d:propfind>"#;
const LIST: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="http://apple.com/ns/ical/"><d:prop><d:displayname/><d:resourcetype/><a:calendar-color/><c:supported-calendar-component-set/><d:current-user-privilege-set/></d:prop></d:propfind>"#;

/// The href inside `name` (current-user-principal, calendar-home-set), made absolute.
fn href_in(answer: &Answer, name: &str) -> Option<String> {
    let tree = parse_xml(&answer.body);
    let node = tree.find(name)?;
    let href = node.text_of("href")?;
    Some(join(&answer.url, &href))
}

/// The calendars at a calendar home (those that hold events).
fn calendars_in(answer: &Answer) -> Vec<DavCalendar> {
    let tree = parse_xml(&answer.body);
    let mut responses = Vec::new();
    tree.all("response", &mut responses);
    responses
        .into_iter()
        .filter_map(|r| {
            let href = r.child("href")?.text.trim().to_string();
            let kind = r.find("resourcetype")?;
            kind.child("calendar")?;
            if let Some(set) = r.find("supported-calendar-component-set") {
                let events = set.children.iter().any(|c| {
                    c.name == "comp" && c.attrs.iter().any(|(k, v)| k == "name" && v.eq_ignore_ascii_case("VEVENT"))
                });
                if !set.children.is_empty() && !events {
                    return None;
                }
            }
            let title = r
                .text_of("displayname")
                .unwrap_or_else(|| href.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string());
            let color = r.text_of("calendar-color").map(|c| c.chars().take(7).collect());
            Some(DavCalendar { href: join(&answer.url, &href), title: tk::head(&title, 200).to_string(), color })
        })
        .collect()
}

/// The calendar home and its calendars for a mailbox's credentials, from `hint` (an address the person gave) or
/// the candidates. Err: why not, in words safe to show.
pub async fn discover(
    username: &str,
    host: &str,
    password: &str,
    hint: Option<&str>,
) -> Result<(String, Vec<DavCalendar>), String> {
    // the address the person gave, or a known provider's, is a destination wanted; the others are guesses
    let (starts, wanted) = match hint.map(str::trim).filter(|h| !h.is_empty()) {
        Some(hint) if allowed_url(hint) => (vec![hint.to_string()], true),
        Some(_) => return Err("the calendar's address must start with https://".into()),
        None => (candidates(username, host)?, provider(username, host).is_some()),
    };
    if starts.is_empty() {
        return Err("no calendar server found for this address: give its CalDAV address".into());
    }
    let mut last = "no calendar server found for this address: give its CalDAV address".to_string();
    for start in starts {
        // the login to no server until one asks for it, then only to that one and what it names, and to a start
        // wanted whenever it needs it (`Login`, m10)
        let mut login = Login::on_ask(username, password);
        if wanted {
            login = login.wanting(&start);
        }
        let asked = dav_hops("PROPFIND", &start, &mut login, Some("0"), Some(PRINCIPAL.into()), &[], 5).await;
        let principal = match asked {
            Ok(answer) if answer.status == 207 => match login.named_in(&answer, "current-user-principal") {
                Ok(found) => found.unwrap_or(answer.url),
                Err(why) => {
                    last = why;
                    continue;
                }
            },
            Ok(answer) => {
                if let Some(why) = refused(answer.status) {
                    return Err(why);
                }
                continue;
            }
            Err(why) => {
                last = why;
                continue;
            }
        };
        let home = match dav_hops("PROPFIND", &principal, &mut login, Some("0"), Some(HOME.into()), &[], 5).await {
            Ok(answer) if answer.status == 207 => match login.named_in(&answer, "calendar-home-set") {
                Ok(found) => found.unwrap_or(principal.clone()),
                Err(why) => {
                    last = why;
                    continue;
                }
            },
            Ok(answer) => {
                if let Some(why) = refused(answer.status) {
                    return Err(why);
                }
                principal.clone()
            }
            Err(why) => {
                last = why;
                continue;
            }
        };
        match dav_hops("PROPFIND", &home, &mut login, Some("1"), Some(LIST.into()), &[], 5).await {
            Ok(answer) if answer.status == 207 => {
                let found = login.kept(calendars_in(&answer));
                if found.is_empty() {
                    last = "no calendar in this account".into();
                    continue;
                }
                return Ok((home, found));
            }
            Ok(answer) => {
                if let Some(why) = refused(answer.status) {
                    return Err(why);
                }
            }
            Err(why) => last = why,
        }
    }
    Err(last)
}

// -- the tools ---------------------------------------------------------------------------------------------------------

/// What the mailboxes' calendars add to `calendar_list` (calendar.rs): their calendars, their events of the period,
/// and the ones that didn't answer.
#[derive(Debug, Default, Clone)]
pub struct Remote {
    pub any: bool,
    pub calendars: Vec<Value>,
    pub events: Vec<Value>,
    pub failed: Vec<String>,
}

impl Remote {
    /// The calendars only (for the write tools: which names are the mailboxes').
    pub fn of(sources: &[Source]) -> Remote {
        let mut remote = Remote { any: !sources.is_empty(), ..Remote::default() };
        for source in sources {
            for calendar in &source.calendars {
                remote.calendars.push(json!({"id": source.calendar_id(calendar), "title": calendar.title,
                                             "source": source.label}));
            }
        }
        remote
    }
}

fn query(from: NaiveDate, to: NaiveDate) -> String {
    let stamp = |d: NaiveDate| d.format("%Y%m%dT000000Z").to_string();
    let (start, end) = (stamp(from - chrono::Duration::days(1)), stamp(to + chrono::Duration::days(2)));
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data><c:expand start="{start}" end="{end}"/></c:calendar-data></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range start="{start}" end="{end}"/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#
    )
}

/// The events of `from`..`to` in the mailboxes' calendars, read now.
pub async fn listed(sources: &[Source], from: NaiveDate, to: NaiveDate) -> Remote {
    let mut remote = Remote::of(sources);
    for source in sources {
        let mut failed = None;
        for calendar in &source.calendars {
            let answer = dav(
                "REPORT",
                &calendar.href,
                &source.username,
                &source.password,
                Some("1"),
                Some(query(from, to)),
                &[],
            )
            .await;
            let answer = match answer {
                Ok(a) if a.status == 207 => a,
                Ok(a) => {
                    failed = Some(refused(a.status).unwrap_or_else(|| format!("answered {}", a.status)));
                    continue;
                }
                Err(why) => {
                    failed = Some(why);
                    break;
                }
            };
            let tree = parse_xml(&answer.body);
            let mut responses = Vec::new();
            tree.all("response", &mut responses);
            for r in responses {
                let (Some(href), Some(data)) =
                    (r.child("href").map(|h| h.text.trim().to_string()), r.text_of("calendar-data"))
                else {
                    continue;
                };
                let href = join(&answer.url, &href);
                for mut event in read_ics(&data) {
                    event["id"] = json!(format!("mail:{}:{href}", source.account));
                    event["calendar"] = json!(source.calendar_id(calendar));
                    if let Some(map) = event.as_object_mut() {
                        map.remove("uid");
                    }
                    remote.events.push(event);
                }
            }
        }
        if let Some(why) = failed {
            remote.failed.push(format!("{}: {why}", source.label));
        }
    }
    remote
}

/// The mailbox calendar `wanted` names (its title, or « title (mailbox) »), if one does.
fn target<'a>(sources: &'a [Source], wanted: &str) -> Option<(&'a Source, &'a DavCalendar)> {
    let wanted = wanted.trim().to_lowercase();
    sources.iter().find_map(|s| {
        s.calendars
            .iter()
            .find(|c| c.title.to_lowercase() == wanted || format!("{} ({})", c.title, s.label).to_lowercase() == wanted)
            .map(|c| (s, c))
    })
}

fn split_id(id: &str) -> Option<(&str, &str)> {
    let rest = id.strip_prefix("mail:")?;
    rest.split_once(':')
}

const UNKNOWN_EVENT: &str = "unknown event id (see calendar_list)";

/// The address `href` names, in `Url`'s own form (the listing's: a space as `%20`, the scheme and host in small
/// letters, no `.` nor `..` step), when it is that of a resource right in the calendar at `calendar`: on the same
/// server, no query, fragment nor login, one name under its folder, which decoded holds no `.`, `..` nor empty step
/// (a slash or backslash encoded in it only between plain names: servers keep a UID's « / » as `%2F`), nor anything
/// a server could read otherwise (« % », « ; », a control character, no UTF-8, a step of dots and spaces only, a
/// character that folds to a dot, a slash, a backslash or a space: `folds`). What the card
/// reads and the DELETE goes to, never `href` as given (review of fix-agent-bypasses, 26/11: `href` had to be that
/// form already, so the same event written another way, or with a slash in its UID, was « unknown »).
fn event_in(href: &str, calendar: &str) -> Option<String> {
    let (Ok(event), Ok(folder)) = (url::Url::parse(href), url::Url::parse(calendar)) else { return None };
    if event.query().is_some()
        || event.fragment().is_some()
        || !event.username().is_empty()
        || event.password().is_some()
        || event.origin() != folder.origin()
    {
        return None;
    }
    let base = folder.path().trim_end_matches('/');
    let name = event.path().strip_prefix(base)?.strip_prefix('/')?;
    if name.is_empty() || name.contains(['/', '\\']) {
        return None;
    }
    let decoded: Vec<u8> = percent_encoding::percent_decode_str(name).collect();
    // what a server could read otherwise (review of bridge-money-sec-1-2, 29/11, m9): one that decodes twice
    // (`x%252F..%252F…`) or drops `;` path parameters (`..;%2F..;%2F…`, Tomcat and other Java servers) steps out of
    // the calendar. A real UID needs none of them: a name with « % » or « ; » once decoded, a control character (where
    // a C server stops reading) or bytes that are no UTF-8 (an overlong « . ») is refused.
    if decoded.iter().any(|b| matches!(b, b'%' | b';') || b.is_ascii_control()) {
        return None;
    }
    let decoded = std::str::from_utf8(&decoded).ok()?;
    // nor on Windows, nor folding Unicode (review 2 of bridge-money-sec-1-2, 29/11, m9): Windows drops a name's
    // trailing dots and spaces (`..%20%2F..%20%2F…` reads as `../../`), its « best-fit » and NFKC read fullwidth dots
    // and slashes as plain ones (`．．／`). A step of dots and spaces only, or a character that folds to one of them, a
    // slash or a backslash, is refused (a real UID has neither).
    if decoded.chars().any(folds) {
        return None;
    }
    let plain = decoded.split(['/', '\\']).all(|step| !step.chars().all(|c| c == '.' || c == ' '));
    plain.then(|| event.to_string())
}

/// A character NFKC turns into a dot, a slash, a backslash or a space (or dots: « ‥ », « … »), or that Windows'
/// « best-fit » reads as a slash or a backslash when a server turns a name into its code page (`event_in`).
fn folds(c: char) -> bool {
    matches!(c,
        '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'        // spaces
        | '\u{2024}'..='\u{2026}' | '\u{fe19}' | '\u{fe30}' | '\u{fe52}' | '\u{ff0e}'    // dots
        | '\u{2044}' | '\u{2215}' | '\u{29f8}' | '\u{ff0f}'                              // slashes
        | '\u{2216}' | '\u{29f5}' | '\u{29f9}' | '\u{fe68}' | '\u{ff3c}')                // backslashes
}

/// The iCalendar text holds one event and nothing else: one VCALENDAR with exactly one VEVENT (its alarms inside, time
/// zones beside), never a task, a journal entry, a contact card or a file.
fn one_event(ics: &str) -> bool {
    let unfolded = ics.replace("\r\n", "\n").replace("\n ", "").replace("\n\t", "");
    let mut open: Vec<String> = Vec::new();
    let (mut calendars, mut events) = (0, 0);
    for line in unfolded.lines() {
        let upper = line.trim().to_ascii_uppercase();
        if let Some(name) = upper.strip_prefix("BEGIN:") {
            match (open.len(), name) {
                (0, "VCALENDAR") => calendars += 1,
                (1, "VEVENT") => events += 1,
                (1, "VTIMEZONE") => {}
                (1, other) if other.starts_with("X-") => {}
                (0, _) | (1, _) => return false,
                _ => {} // inside an event (VALARM) or a time zone (STANDARD, DAYLIGHT)
            }
            open.push(name.to_string());
        } else if let Some(name) = upper.strip_prefix("END:") {
            if open.pop().as_deref() != Some(name) {
                return false;
            }
        } else if open.is_empty() && !upper.is_empty() {
            return false;
        }
    }
    open.is_empty() && calendars == 1 && events == 1
}

/// The event `id` names, when `calendar_delete` may delete it (security review 26/11, E5): one of the mailbox's known
/// calendars, its address that of a resource right in it (`event_in`), and what is there now, read without following
/// a redirect (`dav_here`), one event (`one_event`), not repeating: (its mailbox, its address in `Url`'s form, the
/// event). Err: why not, for the agent; nothing is deleted then (and no card is asked: there is nothing to ask about).
async fn event_at<'a>(id: &str, sources: &'a [Source]) -> Result<(&'a Source, String, Value), String> {
    let (account, href) = split_id(id).ok_or(UNKNOWN_EVENT)?;
    let source = sources.iter().find(|s| s.account == account).ok_or(UNKNOWN_EVENT)?;
    let href = source.calendars.iter().find_map(|c| event_in(href, &c.href)).ok_or(UNKNOWN_EVENT)?;
    let body = match dav_here("GET", &href, &source.username, &source.password).await? {
        a if a.status == 200 => a.body,
        a if a.status == 404 => return Err("no such event any more".into()),
        a => return Err(refused(a.status).unwrap_or_else(|| format!("answered {}", a.status))),
    };
    let mut events = read_ics(&body);
    if !one_event(&body) || events.len() != 1 {
        return Err("not one event of this calendar (see calendar_list)".into());
    }
    let event = events.remove(0);
    if event.get("recurring").map(py::truthy).unwrap_or(false) {
        return Err("a repeating event: the person changes or deletes it in their calendar app (tell them)".into());
    }
    Ok((source, href, event))
}

/// The event `id` of a mailbox's calendar that `calendar_delete` would delete now (its title, its start, the
/// mailbox's label: `event_at`). Err: not one, and why (agent_tools.rs `delete_card` says it: no card, nothing deleted).
pub async fn deletable(id: &str, sources: &[Source]) -> Result<(String, String, String), String> {
    let (source, _, event) = event_at(id, sources).await?;
    let field = |k: &str| event.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Ok((field("title"), field("start"), source.label.clone()))
}

/// The tools' work on the mailboxes' calendars: an event added to one of them (its calendar named, or no phone copy
/// to ask), or one of their events deleted. None: not theirs (the phone's queue takes it).
pub async fn handle(name: &str, arguments: &Dict, sources: &[Source], phone: bool) -> Option<Dict> {
    if sources.is_empty() {
        return None;
    }
    match name {
        "calendar_add" => {
            let wanted = tk::str_or_empty(arguments.get("calendar"));
            let (source, calendar) = match target(sources, &wanted) {
                Some(found) => found,
                None if !phone => match sources.iter().find_map(|s| s.calendars.first().map(|c| (s, c))) {
                    Some(found) => found,
                    None => return Some(tool_text("no calendar to add to", true)),
                },
                None => return None,
            };
            let event = match crate::calendar::new_event(arguments) {
                Ok(event) => event,
                Err(why) => return Some(tool_text(&why, true)),
            };
            let uid = format!("{}@bipagents", uuid::Uuid::new_v4());
            let Some(ics) = write_ics(&uid, &event, Utc::now()) else {
                return Some(tool_text("start: an ISO date-time or a date", true));
            };
            let url = join(&format!("{}/", calendar.href.trim_end_matches('/')), &format!("{uid}.ics"));
            let put =
                dav("PUT", &url, &source.username, &source.password, None, Some(ics), &[("If-None-Match", "*")]).await;
            Some(match put {
                Ok(a) if (200..300).contains(&a.status) => tool_text(
                    &format!(
                        "Added to « {} » ({}): the person sees it in their calendar.",
                        calendar.title, source.label
                    ),
                    false,
                ),
                Ok(a) => tk::tool_failure(
                    &refused(a.status).unwrap_or_else(|| format!("not added ({})", a.status)),
                    &format!("I couldn't add it to your calendar « {} » just now.", calendar.title),
                ),
                Err(why) => tk::tool_failure(
                    &format!("not added: {why}"),
                    &format!("I couldn't add it to your calendar « {} » just now.", calendar.title),
                ),
            })
        }
        "calendar_update" | "calendar_delete" => {
            let id = tk::strip(&tk::str_or_empty(arguments.get("id"))).to_string();
            let (account, _) = split_id(&id)?;
            if !sources.iter().any(|s| s.account == account) {
                return Some(tool_text(UNKNOWN_EVENT, true));
            }
            if name == "calendar_update" {
                return Some(tool_text(
                    "an event of a mailbox's calendar is changed in the person's calendar app (tell them), or deleted \
and added again",
                    true,
                ));
            }
            // only an event's own address, one event there, not repeating: the same check as its card's (`deletable`)
            let (source, href) = match event_at(&id, sources).await {
                Ok((source, href, _)) => (source, href),
                Err(why) => return Some(tool_text(&why, true)),
            };
            // its address as `event_at` read it, and never sent elsewhere (`dav_here`)
            Some(match dav_here("DELETE", &href, &source.username, &source.password).await {
                Ok(a) if (200..300).contains(&a.status) => tool_text(&format!("Deleted from {}.", source.label), false),
                Ok(a) => tk::tool_failure(
                    &refused(a.status).unwrap_or_else(|| format!("not deleted ({})", a.status)),
                    "I couldn't remove it from your calendar just now.",
                ),
                Err(why) => tk::tool_failure(
                    &format!("not deleted: {why}"),
                    "I couldn't remove it from your calendar just now.",
                ),
            })
        }
        _ => None,
    }
}

/// `escape` for the tests' own answers.
pub fn xml_escape(text: &str) -> String {
    escape(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Security review 26/11 (E5): only an event's own address right in a known calendar, and only one event there.
    #[test]
    fn only_an_events_own_address_and_one_event_there_may_be_deleted() {
        let cal = "https://dav.example/dav/calendars/alex/work/";
        let r1 = "https://dav.example/dav/calendars/alex/work/r1.ics";
        let one = "https://dav.example/dav/calendars/alex/work/r%20one.ics";
        let slash = "https://dav.example/dav/calendars/alex/work/abc%2Fdef.ics";
        let small = slash.replace("%2F", "%2f");
        // its address as the listing writes it, or the same written another way (review of fix-agent-bypasses, 26/11):
        // what the card reads and the DELETE goes to is always the listing's form
        for (href, address) in [
            (r1, r1),
            (one, one),
            ("https://dav.example/dav/calendars/alex/work/r one.ics", one),
            ("HTTPS://DAV.Example/dav/calendars/alex/work/r1.ics", r1),
            ("https://dav.example:443/dav/calendars/alex/work/r1.ics", r1),
            ("https://dav.example/dav/calendars/alex/work/./r1.ics", r1),
            ("https://dav.example/dav/calendars/alex/work/sub/../r1.ics", r1),
            // a UID with « / », kept encoded by the server
            (slash, slash),
            (small.as_str(), small.as_str()),
        ] {
            assert_eq!(event_in(href, cal).as_deref(), Some(address), "{href}");
        }
        for bad in [
            "https://dav.example/dav/calendars/alex/work/",
            "https://dav.example/dav/calendars/alex/work",
            "https://dav.example/dav/calendars/alex/work/../../../files/alex/contrat.pdf",
            "https://dav.example/dav/calendars/alex/work/%2e%2e/%2e%2e/files/x",
            "https://dav.example/dav/calendars/alex/work/..%2F..%2Ffiles%2Fx",
            "https://dav.example/dav/calendars/alex/work/abc%2F..%2F..%2Ffiles%2Fx",
            "https://dav.example/dav/calendars/alex/work/%2e%2e%2f%2e%2e%2ffiles",
            "https://dav.example/dav/calendars/alex/work/..%5C..%5Cfiles",
            "https://dav.example/dav/calendars/alex/work/%2Fetc%2Fpasswd",
            "https://dav.example/dav/calendars/alex/work/a%2F%2Fb.ics",
            "https://dav.example/dav/calendars/alex/work/a%2F.%2Fb.ics",
            "https://dav.example/dav/calendars/alex/work/a\\b.ics",
            "https://dav.example/dav/calendars/alex/work/sub/r1.ics",
            "https://dav.example/dav/calendars/alex/work/r1.ics?",
            "https://dav.example/dav/calendars/alex/work/r1.ics?x=1",
            "https://dav.example/dav/calendars/alex/work/r1.ics#x",
            "https://alex@dav.example/dav/calendars/alex/work/r1.ics",
            "https://dav.example:8443/dav/calendars/alex/work/r1.ics",
            "http://dav.example/dav/calendars/alex/work/r1.ics",
            "https://other.example/dav/calendars/alex/work/r1.ics",
            "https://dav.example/dav/calendars/alex/workshop/r1.ics",
            "/dav/calendars/alex/work/r1.ics",
        ] {
            assert_eq!(event_in(bad, cal), None, "{bad}");
        }
        let event = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Paris\r\nBEGIN:STANDARD\r\n\
END:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:1\r\nDTSTART:20261023T120000Z\r\nBEGIN:VALARM\r\n\
ACTION:DISPLAY\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert!(one_event(event));
        for bad in [
            "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:t\r\nEND:VTODO\r\nEND:VCALENDAR\r\n",
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nEND:VEVENT\r\nBEGIN:VTODO\r\nEND:VTODO\r\nEND:VCALENDAR\r\n",
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:2\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            "BEGIN:VCARD\r\nFN:Alex\r\nEND:VCARD\r\n",
            "%PDF-1.7\nBEGIN:VCALENDAR\nBEGIN:VEVENT\nEND:VEVENT\nEND:VCALENDAR\n",
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nEND:VCALENDAR\r\n",
            "<html>Travail</html>",
            "",
        ] {
            assert!(!one_event(bad), "{bad}");
        }
    }

    /// RED (review): a name that a server decoding twice (`%252F` -> `%2F` -> `/`), or one that drops `;` path
    /// parameters before decoding, would read as steps out of the calendar is still taken as one plain name.
    #[test]
    fn review_red_a_name_that_steps_out_when_decoded_twice_is_refused() {
        let cal = "https://dav.example/dav/calendars/alex/work/";
        for href in [
            "https://dav.example/dav/calendars/alex/work/x%252F..%252F..%252F..%252Ffiles%252Falex%252Finvite.ics",
            "https://dav.example/dav/calendars/alex/work/..;%2F..;%2F..;%2Ffiles%2Falex%2Finvite.ics",
        ] {
            assert_eq!(event_in(href, cal), None, "{href}");
        }
    }

    /// m9, the same family: what a server could read otherwise once decoded (another `%`, a `;` encoded or not, a
    /// control character a C server stops at, bytes that are no UTF-8: an overlong « . »), refused too; a real event's
    /// name keeps its space, its encoded slash or backslash.
    #[test]
    fn a_name_a_server_could_read_otherwise_is_refused() {
        let cal = "https://dav.example/dav/calendars/alex/work/";
        for name in ["%252e%252e", "r1.ics;x=1", "..;", "..%3B%2F..%3B%2Ffiles", "..%00", "%00", "x%01.ics", "a%7F.ics",
                     "%C0%AE%C0%AE%2F%C0%AE%C0%AE%2Ffiles", "x%FF.ics", "50%25.ics"] {
            assert_eq!(event_in(&format!("{cal}{name}"), cal), None, "{name}");
        }
        for name in ["r%20one.ics", "abc%2Fdef.ics", "a%5Cb.ics", "f%C3%AAte.ics", "040000008200E00074C5B7101A82E008.ics",
                     "abc%40google.com.ics", "a+b=c.ics"] {
            assert!(event_in(&format!("{cal}{name}"), cal).is_some(), "{name}");
        }
    }

    #[test]
    fn xml_as_servers_write_it() {
        let body = r#"<?xml version="1.0"?><multistatus xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
            <response><href>/cal/home/</href><propstat><prop><resourcetype><collection/><C:calendar/></resourcetype>
            <displayname>Perso &amp; famille</displayname><C:supported-calendar-component-set><C:comp name="VEVENT"/>
            </C:supported-calendar-component-set></prop></propstat></response>
            <response><href>/cal/tasks/</href><propstat><prop><resourcetype><collection/><C:calendar/></resourcetype>
            <C:supported-calendar-component-set><C:comp name="VTODO"/></C:supported-calendar-component-set></prop></propstat></response>
            <response><href>/cal/</href><propstat><prop><resourcetype><collection/></resourcetype></prop></propstat></response>
            </multistatus>"#;
        let answer = Answer { status: 207, body: body.into(), url: "https://dav.example/cal/".into() };
        assert_eq!(
            calendars_in(&answer),
            vec![DavCalendar {
                href: "https://dav.example/cal/home/".into(),
                title: "Perso & famille".into(),
                color: None
            }]
        );
        let cdata = parse_xml("<a><b><![CDATA[x<y]]></b></a>");
        assert_eq!(cdata.text_of("b").as_deref(), Some("x<y"));
    }

    #[test]
    fn icalendar_read_and_written() {
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nDTSTART;VALUE=DATE:20261023\r\nDTEND;VALUE=DATE:20261026\r\n\
SUMMARY:Salon\\, Paris\r\nDESCRIPTION:Stand B4\\nAllée 2\r\nBEGIN:VALARM\r\nDESCRIPTION:alarm\r\nEND:VALARM\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:2\r\nDTSTART;TZID=Europe/Paris:20261022T100000\r\nDURATION:PT1H30M\r\nSUMMARY:Dentiste avec un titre \r\n \
très long\r\nRRULE:FREQ=WEEKLY\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let events = read_ics(ics);
        assert_eq!(events[0]["start"], "2026-10-23");
        assert_eq!(events[0]["end"], "2026-10-25");
        assert_eq!(events[0]["title"], "Salon, Paris");
        assert_eq!(events[0]["notes"], "Stand B4\nAllée 2");
        assert_eq!(events[1]["start"], "2026-10-22T10:00:00");
        assert_eq!(events[1]["end"], "2026-10-22T11:30:00");
        assert_eq!(events[1]["title"], "Dentiste avec un titre très long");
        assert_eq!(events[1]["recurring"], true);
        let now = Utc.with_ymd_and_hms(2026, 10, 21, 8, 0, 0).unwrap();
        let written =
            write_ics("u1", &json!({"title": "Congés", "start": "2026-12-21", "end": "2026-12-24"}), now).unwrap();
        assert!(written.contains("DTSTART;VALUE=DATE:20261221\r\nDTEND;VALUE=DATE:20261225\r\n"), "{written}");
        let back = read_ics(&written);
        assert_eq!((back[0]["start"].clone(), back[0]["end"].clone()), (json!("2026-12-21"), json!("2026-12-24")));
        let timed = write_ics(
            "u2",
            &json!({"title": "a;b", "start": "2026-10-30T10:00:00+02:00",
                                            "end": "2026-10-30T11:00:00+02:00"}),
            now,
        )
        .unwrap();
        assert!(timed.contains("DTSTART:20261030T080000Z") && timed.contains("SUMMARY:a\\;b"), "{timed}");
        assert_eq!(duration_minutes("P1DT2H"), Some(1560));
    }

    #[test]
    fn where_to_look() {
        assert_eq!(candidates("alex@icloud.com", "imap.mail.me.com").unwrap(), vec!["https://caldav.icloud.com/"]);
        // where each documents it, a 401 there without the login (m10-a: Fastmail's root is a 404, Zoho's a 501)
        let fastmail = candidates("alex@fastmail.com", "imap.fastmail.com").unwrap();
        assert_eq!(fastmail, vec!["https://caldav.fastmail.com/dav/"]);
        assert_eq!(
            candidates("alex@exemple.org", "imappro.zoho.eu").unwrap(),
            vec!["https://calendar.zoho.eu/.well-known/caldav"]
        );
        assert_eq!(provider("alex@zoho.com", "imap.zoho.com"), Some("https://calendar.zoho.com/.well-known/caldav"));
        assert_eq!(provider("alex@exemple.org", "imap.exemple.org"), None);
        assert!(candidates("alex@gmail.com", "imap.gmail.com").is_err());
        assert!(candidates("alex@outlook.fr", "outlook.office365.com").is_err());
        assert_eq!(
            candidates("alex@exemple.org", "imap.exemple.org").unwrap(),
            vec!["https://exemple.org/.well-known/caldav", "https://exemple.org/remote.php/dav/"]
        );
        assert!(
            allowed_url("http://127.0.0.1:8080/dav/")
                && !allowed_url("http://dav.example/")
                && allowed_url("https://x.example/")
        );
    }

    // -- where the mailbox's login goes (review of bridge-money-sec-1-2, 29/11, m10) ---------------------------------

    type Seen = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    /// A server on 127.0.0.1 that keeps each request as it came (its head and its body) and answers what `answer`
    /// says. `localhost` names another origin: another host, without the network.
    async fn raw_server(answer: impl Fn(&str) -> String + Send + Sync + 'static) -> (u16, Seen) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen: Seen = Default::default();
        let (kept, answer) = (seen.clone(), std::sync::Arc::new(answer));
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else { return };
                let (kept, answer) = (kept.clone(), answer.clone());
                tokio::spawn(async move {
                    let (mut got, mut buf) = (Vec::new(), vec![0u8; 65536]);
                    let head = loop {
                        if let Some(at) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                            break at + 4;
                        }
                        match s.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => got.extend_from_slice(&buf[..n]),
                        }
                    };
                    let length = String::from_utf8_lossy(&got[..head])
                        .to_ascii_lowercase()
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
                        .unwrap_or(0);
                    while got.len() < head + length {
                        match s.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => got.extend_from_slice(&buf[..n]),
                        }
                    }
                    let text = String::from_utf8_lossy(&got).to_string();
                    kept.lock().unwrap().push(text.clone());
                    let _ = s.write_all(answer(&text).as_bytes()).await;
                    let _ = s.shutdown().await;
                });
            }
        });
        (port, seen)
    }

    fn reply(status: &str, headers: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    }

    fn multistatus(responses: &str) -> String {
        reply(
            "207 Multi-Status",
            "Content-Type: application/xml; charset=utf-8\r\n",
            &format!(r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:" xmlns:cal="urn:ietf:params:xml:ns:caldav">{responses}</d:multistatus>"#),
        )
    }

    fn asks_login() -> String {
        reply("401 Unauthorized", "WWW-Authenticate: Basic realm=\"dav\"\r\n", "")
    }

    fn path_of(request: &str) -> &str {
        request.split_whitespace().nth(1).unwrap_or("")
    }

    /// The request carries the mailbox's login (alex@exemple.org, app-pass).
    fn with_login(request: &str) -> bool {
        use base64::Engine;
        let login = base64::engine::general_purpose::STANDARD.encode("alex@exemple.org:app-pass");
        request.to_ascii_lowercase().contains(&format!("\r\nauthorization: basic {}\r\n", login.to_ascii_lowercase()))
    }

    fn any_login(seen: &Seen) -> bool {
        seen.lock().unwrap().iter().any(|r| r.to_ascii_lowercase().contains("\r\nauthorization:"))
    }

    fn principal_at(href: &str) -> String {
        multistatus(&format!("<d:response><d:href>/</d:href><d:propstat><d:prop><d:current-user-principal><d:href>{href}</d:href></d:current-user-principal></d:prop></d:propstat></d:response>"))
    }

    fn home_at(href: &str) -> String {
        multistatus(&format!("<d:response><d:href>/p/</d:href><d:propstat><d:prop><cal:calendar-home-set><d:href>{href}</d:href></cal:calendar-home-set></d:prop></d:propstat></d:response>"))
    }

    fn calendars_at(home: &str) -> String {
        multistatus(&format!("<d:response><d:href>{home}work/</d:href><d:propstat><d:prop><d:displayname>Travail</d:displayname><d:resourcetype><d:collection/><cal:calendar/></d:resourcetype></d:prop></d:propstat></d:response>"))
    }

    /// RED (review, hors diff): `dav` follows a redirect by sending the mailbox's login again, to any https host (and
    /// to this machine over http): a PUT of `calendar_add` (or the listing, the discovery) sent by its server to
    /// another host takes the mail password there. reqwest's own redirect policy would drop `Authorization` there.
    #[tokio::test]
    async fn review_red_a_put_redirected_to_another_host_never_carries_the_mailbox_password() {
        let (b, seen_b) =
            raw_server(|_| "HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()).await;
        let (a, _) = raw_server(move |_| {
            format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: http://localhost:{b}/ailleurs.ics\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        })
        .await;
        let url = format!("http://127.0.0.1:{a}/dav/calendars/alex/work/x.ics");
        let put = dav("PUT", &url, "alex@exemple.org", "app-pass", None,
                      Some("BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n".into()), &[("If-None-Match", "*")]).await;
        let got = seen_b.lock().unwrap().join("\n---\n");
        eprintln!("REVIEW put -> {:?}; the other host got: {got}", put.as_ref().map(|a| a.status));
        assert!(!got.to_ascii_lowercase().contains("authorization:"),
                "the mailbox's password went to another host: {got}");
    }

    /// m10: a PUT whose server moves it on its own origin is followed with the login (`calendar_add` still works
    /// there); one sent to another host is not followed at all, nor a « see other » (a 303 names something to read,
    /// never where to write: a PUT followed with its body to it wrote there).
    #[tokio::test]
    async fn a_put_follows_a_redirect_on_its_own_server_only_and_never_a_see_other() {
        let (b, seen_b) = raw_server(|_| reply("201 Created", "", "")).await;
        let (a, seen_a) = raw_server(move |request| match path_of(request) {
            _ if !with_login(request) => asks_login(),
            "/dav/cal/work/moved.ics" => reply("308 Permanent Redirect", "Location: /dav/cal/work/here.ics\r\n", ""),
            "/dav/cal/work/here.ics" => reply("201 Created", "", ""),
            "/dav/cal/work/away.ics" => {
                reply("307 Temporary Redirect", &format!("Location: http://localhost:{b}/dav/cal/work/away.ics\r\n"), "")
            }
            "/dav/cal/work/seen.ics" => reply("303 See Other", "Location: /dav/cal/work/other.ics\r\n", ""),
            _ => reply("404 Not Found", "", ""),
        })
        .await;
        let put = |name: &str| {
            let url = format!("http://127.0.0.1:{a}/dav/cal/work/{name}.ics");
            async move {
                dav("PUT", &url, "alex@exemple.org", "app-pass", None, Some("BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n".into()),
                    &[("If-None-Match", "*")])
                    .await
            }
        };
        let moved = put("moved").await.unwrap();
        assert_eq!((moved.status, moved.url.ends_with("/here.ics")), (201, true));
        let away = put("away").await;
        assert!(away.as_ref().is_err_and(|why| why.contains("another host")), "{:?}", away.map(|a| a.status));
        let seen = put("seen").await;
        assert!(seen.as_ref().is_err_and(|why| why.contains("see other")), "{:?}", seen.map(|a| a.status));
        assert!(seen_b.lock().unwrap().is_empty(), "{:?}", seen_b.lock().unwrap());
        let paths: Vec<String> = seen_a.lock().unwrap().iter().map(|r| path_of(r).to_string()).collect();
        assert_eq!(paths, ["/dav/cal/work/moved.ics", "/dav/cal/work/here.ics", "/dav/cal/work/away.ics",
                           "/dav/cal/work/seen.ics"]);
        assert!(seen_a.lock().unwrap().iter().all(|r| with_login(r)), "the login given at once, where it was given");
    }

    /// m10: the listing (a REPORT on each calendar, its login sent at once) follows a calendar moved on its own server,
    /// never one sent to another host: that one is said not to answer, its login kept.
    #[tokio::test]
    async fn a_listing_redirected_to_another_host_never_carries_the_mailbox_password() {
        let (b, seen_b) = raw_server(|_| multistatus("")).await;
        let event = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:n1\r\nDTSTART:20261023T120000Z\r\nDTEND:20261023T130000Z\r\n\
SUMMARY:Dentiste\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let (a, seen_a) = raw_server(move |request| match path_of(request) {
            _ if !with_login(request) => asks_login(),
            "/dav/cal/old/" => reply("308 Permanent Redirect", "Location: /dav/cal/new/\r\n", ""),
            "/dav/cal/new/" => multistatus(&format!(
                "<d:response><d:href>/dav/cal/new/n1.ics</d:href><d:propstat><d:prop><cal:calendar-data>{}</cal:calendar-data></d:prop></d:propstat></d:response>",
                escape(event)
            )),
            "/dav/cal/away/" => {
                reply("307 Temporary Redirect", &format!("Location: http://localhost:{b}/dav/cal/away/\r\n"), "")
            }
            _ => reply("404 Not Found", "", ""),
        })
        .await;
        let calendar =
            |name: &str| DavCalendar { href: format!("http://127.0.0.1:{a}/dav/cal/{name}/"), title: name.into(), color: None };
        let source = Source {
            account: "m1".into(),
            label: "Mail perso".into(),
            username: "alex@exemple.org".into(),
            password: "app-pass".into(),
            calendars: vec![calendar("old"), calendar("away")],
        };
        let day = NaiveDate::from_ymd_opt(2026, 10, 21).unwrap();
        let remote = listed(&[source], day, day + chrono::Duration::days(10)).await;
        assert_eq!(remote.events.len(), 1, "{:?}", remote.events);
        assert!(remote.events[0]["id"].as_str().unwrap().ends_with("/dav/cal/new/n1.ics"), "{:?}", remote.events);
        assert!(remote.failed.len() == 1 && remote.failed[0].contains("another host"), "{:?}", remote.failed);
        assert!(seen_b.lock().unwrap().is_empty(), "{:?}", seen_b.lock().unwrap());
        assert_eq!(seen_a.lock().unwrap().len(), 3);
    }

    /// m10: a discovery gave the login at once to its first address, the mail domain's web site for a domain of one's
    /// own (`https://<domain>/.well-known/caldav`), and on to wherever it was sent. Now it gives it to no server until
    /// one asks for it (a 401): the site that sends to the provider (RFC 6764) never gets it, the provider asking does.
    #[tokio::test]
    async fn a_discovery_gives_the_login_only_to_the_server_that_asks_for_it() {
        let (c, seen_c) = raw_server(|request| match path_of(request) {
            _ if !with_login(request) => asks_login(),
            "/dav/" => principal_at("/dav/p/"),
            "/dav/p/" => home_at("/dav/cal/"),
            "/dav/cal/" => calendars_at("/dav/cal/"),
            _ => reply("404 Not Found", "", ""),
        })
        .await;
        let (w, seen_w) =
            raw_server(move |_| reply("301 Moved Permanently", &format!("Location: http://localhost:{c}/dav/\r\n"), ""))
                .await;
        let site = format!("http://127.0.0.1:{w}/.well-known/caldav");
        let found = discover("alex@exemple.org", "imap.exemple.org", "app-pass", Some(&site)).await.unwrap();
        assert_eq!(found.0, format!("http://localhost:{c}/dav/cal/"));
        assert_eq!(found.1.iter().map(|c| c.href.as_str()).collect::<Vec<_>>(), [format!("http://localhost:{c}/dav/cal/work/")]);
        assert!(!any_login(&seen_w), "the site got the login: {:?}", seen_w.lock().unwrap());
        let asked = seen_c.lock().unwrap().clone();
        assert!(!asked[0].to_ascii_lowercase().contains("\r\nauthorization:"), "given before it was asked: {}", asked[0]);
        assert!(with_login(&asked[1]) && path_of(&asked[1]) == "/dav/", "{asked:?}");
    }

    /// m10: once a server has the login, a redirect to another host is not followed: nothing sent there.
    #[tokio::test]
    async fn a_discovery_never_takes_the_login_to_another_host_after_a_redirect() {
        let (b, seen_b) = raw_server(|request| if with_login(request) { principal_at("/dav/p/") } else { asks_login() }).await;
        let (a, seen_a) = raw_server(move |request| {
            if with_login(request) {
                reply("307 Temporary Redirect", &format!("Location: http://localhost:{b}/dav/\r\n"), "")
            } else {
                asks_login()
            }
        })
        .await;
        let start = format!("http://127.0.0.1:{a}/dav/");
        let found = discover("alex@exemple.org", "imap.exemple.org", "app-pass", Some(&start)).await;
        assert!(found.as_ref().is_err_and(|why| why.contains("another host")), "{found:?}");
        assert!(seen_b.lock().unwrap().is_empty(), "{:?}", seen_b.lock().unwrap());
        assert_eq!(seen_a.lock().unwrap().len(), 2);
    }

    /// m10, the providers: iCloud's `caldav.icloud.com` names its calendars' home on another host
    /// (`https://pNN-caldav.icloud.com:443/<id>/calendars/`) once logged in. That host asking, it gets the login, and
    /// the calendars found there are kept; a server not logged in naming another host gives it nothing.
    #[tokio::test]
    async fn a_logged_in_servers_own_addresses_are_followed_as_icloud_names_them() {
        let (b, seen_b) = raw_server(|request| match path_of(request) {
            _ if !with_login(request) => asks_login(),
            "/123/calendars/" => calendars_at("/123/calendars/"),
            _ => reply("404 Not Found", "", ""),
        })
        .await;
        let (a, seen_a) = raw_server(move |request| match path_of(request) {
            _ if !with_login(request) => asks_login(),
            "/" => principal_at("/123/principal/"),
            "/123/principal/" => home_at(&format!("http://localhost:{b}/123/calendars/")),
            _ => reply("404 Not Found", "", ""),
        })
        .await;
        let start = format!("http://127.0.0.1:{a}/");
        let (home, calendars) = discover("alex@exemple.org", "imap.exemple.org", "app-pass", Some(&start)).await.unwrap();
        assert_eq!(home, format!("http://localhost:{b}/123/calendars/"));
        assert_eq!(calendars.len(), 1);
        assert_eq!(calendars[0].href, format!("http://localhost:{b}/123/calendars/work/"));
        let asked = seen_b.lock().unwrap().clone();
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert!(!asked[0].to_ascii_lowercase().contains("\r\nauthorization:") && with_login(&asked[1]), "{asked:?}");
        assert_eq!(seen_a.lock().unwrap().len(), 3, "a 401, then the principal and the home with the login");
    }

    /// m10: where a redirect (or an address an answer names) may lead, and when the login goes there.
    #[test]
    fn a_redirect_never_leads_from_elsewhere_to_this_machine_nor_takes_the_login_to_another_host() {
        let u = |s: &str| url::Url::parse(s).unwrap();
        for here in ["http://127.0.0.1:8080/", "http://localhost/", "http://[::1]/", "https://10.1.2.3/", "https://172.16.0.1/",
                     "https://192.168.1.10/", "https://100.91.112.69/", "https://169.254.169.254/", "https://0.0.0.0/",
                     "https://[fd00::1]/", "https://[fe80::1]/", "https://[::ffff:127.0.0.1]/", "https://nas/",
                     "https://nas.local/", "https://x.localhost/", "https://2130706433/"] {
            assert!(private(&u(here)), "{here}");
        }
        for there in ["https://caldav.icloud.com/", "https://8.8.8.8/", "https://100.200.0.1/", "https://[2a01:4f8::1]/"] {
            assert!(!private(&u(there)), "{there}");
        }
        // (review 2) a public IPv4 behind NAT64's well-known prefix, or written inside as « compatible », is not
        // private; NAT64's local-use prefix is
        for there in ["https://[64:ff9b::8.8.8.8]/", "https://[::8.8.8.8]/"] {
            assert!(!private(&u(there)), "{there}");
        }
        assert!(private(&u("https://[64:ff9b:1::a00:1]/")));
        let calendar = u("https://dav.example/cal/work/");
        let mut at = Login::at(calendar.as_str(), "alex@exemple.org", "app-pass");
        assert!(at.goes(&calendar, &u("https://dav.example/cal/elsewhere/"), false).is_ok());
        for away in ["https://other.example/cal/", "https://dav.example:8443/cal/", "http://127.0.0.1:8642/v1/runs",
                     "https://192.168.1.1/", "http://dav.example/cal/"] {
            assert!(at.goes(&calendar, &u(away), false).is_err(), "{away}");
        }
        assert!(!at.asked(&u("https://other.example/")), "outside a discovery, nobody asking gets it");
        // a discovery: the site sends to its provider (no server has the login yet), never into this machine
        let site = u("https://exemple.org/.well-known/caldav");
        let mut look = Login::on_ask("alex@exemple.org", "app-pass");
        // (m10-b) another host the site's answer names: not followed, the site never had the login
        assert!(look.goes(&site, &u("https://caldav.provider.example/p/"), true).is_err() && look.named.is_empty());
        assert!(look.goes(&site, &u("https://caldav.provider.example/dav/"), false).is_ok());
        assert!(look.goes(&site, &u("https://192.168.1.1/dav/"), false).is_err());
        assert!(look.goes(&site, &u("http://localhost:8642/"), false).is_err());
        let provider = u("https://caldav.provider.example/dav/");
        assert!(look.asked(&provider) && look.sent_to(&provider));
        // given now: a redirect elsewhere is not followed; an address it names is, the login there when it asks
        assert!(look.goes(&provider, &u("https://evil.example/"), false).is_err());
        assert!(!look.asked(&u("https://evil.example/")));
        let home = u("https://p42-caldav.provider.example/123/calendars/");
        assert!(look.goes(&provider, &home, true).is_ok() && look.asked(&home));
        assert!(look.goes(&provider, &u("https://10.0.0.5/"), true).is_err());
    }

    /// RED (review 2, m10): Fastmail as it answers without the login (live probe 29/11, no login sent): a PROPFIND on
    /// `https://caldav.fastmail.com/` is a 404, on `/dav/` a 401 (Basic). The table starts at `/`, the login no longer
    /// goes with the first request: nobody asks for it there, the discovery ends « no calendar server found ».
    /// (`/` with the login answered as `/dav/` here: what the former bridge got there, not checked.)
    #[tokio::test]
    async fn review2_red_fastmail_as_it_answers_without_the_login_is_still_found() {
        let (a, _) = raw_server(|request| match (path_of(request), with_login(request)) {
            ("/", false) => reply("404 Not Found", "", ""),
            (_, false) => asks_login(),
            ("/" | "/dav/", true) => principal_at("/dav/principals/user/alex/"),
            ("/dav/principals/user/alex/", true) => home_at("/dav/calendars/user/alex/"),
            ("/dav/calendars/user/alex/", true) => calendars_at("/dav/calendars/user/alex/"),
            _ => reply("404 Not Found", "", ""),
        })
        .await;
        let start = url::Url::parse(&candidates("alex@fastmail.com", "imap.fastmail.com").unwrap()[0]).unwrap();
        let hint = format!("http://127.0.0.1:{a}{}", start.path());
        let found = discover("alex@exemple.org", "imap.fastmail.com", "app-pass", Some(&hint)).await;
        assert!(found.as_ref().is_ok_and(|(_, c)| c.len() == 1), "{found:?}");
    }

    /// m10-a: the address the person gave (or a known provider's) is a destination wanted: one answering without the
    /// login neither a success nor a redirect (Fastmail's root: a 404, Zoho's: a 501, a 403) gets it all the same,
    /// after a first request without it. A guessed start never does; and a wanted one that sends elsewhere first keeps
    /// it (`a_discovery_gives_the_login_only_to_the_server_that_asks_for_it`).
    #[tokio::test]
    async fn a_wanted_start_answering_no_success_without_the_login_gets_it() {
        for status in ["404 Not Found", "501 Not Implemented", "403 Forbidden"] {
            let (a, seen) = raw_server(move |request| match (path_of(request), with_login(request)) {
                (_, false) => reply(status, "", ""),
                ("/", true) => principal_at("/p/"),
                ("/p/", true) => home_at("/cal/"),
                ("/cal/", true) => calendars_at("/cal/"),
                _ => reply("404 Not Found", "", ""),
            })
            .await;
            let start = format!("http://127.0.0.1:{a}/");
            let found = discover("alex@exemple.org", "imap.exemple.org", "app-pass", Some(&start)).await;
            assert!(found.as_ref().is_ok_and(|(_, c)| c.len() == 1), "{status}: {found:?}");
            let asked = seen.lock().unwrap().clone();
            let first = asked[0].to_ascii_lowercase();
            assert!(!first.contains("\r\nauthorization:") && with_login(&asked[1]), "{asked:?}");
        }
        let u = |s: &str| url::Url::parse(s).unwrap();
        let mut guessed = Login::on_ask("alex@exemple.org", "app-pass");
        assert!(!guessed.needed(&u("https://exemple.org/.well-known/caldav")) && guessed.given.is_empty());
        let zoho = "https://calendar.zoho.eu/.well-known/caldav";
        let mut wanted = Login::on_ask("alex@exemple.org", "app-pass").wanting(zoho);
        assert!(!wanted.needed(&u("https://exemple.org/")) && wanted.given.is_empty());
        assert!(wanted.needed(&u("https://calendar.zoho.eu/caldav/")));
        assert!(wanted.sent_to(&u("https://calendar.zoho.eu/")) && !wanted.needed(&u(zoho)), "given once");
        let at = Login::at("https://dav.example/cal/", "alex@exemple.org", "app-pass");
        let mut at = at.wanting("https://o.example/");
        assert!(!at.needed(&u("https://o.example/")), "outside a discovery, nobody gets it");
    }

    /// RED (review 2, m10): « a server not logged in naming another host gives it nothing » (the iCloud test's doc):
    /// a server answering without asking for the login, its principal named on another host, still leads the login
    /// there when that host asks (no server had it yet: `goes` lets a named address through as a redirect).
    #[tokio::test]
    async fn review2_red_a_server_not_logged_in_never_names_where_the_login_goes() {
        let (b, seen_b) = raw_server(|request| if with_login(request) { principal_at("/p/") } else { asks_login() }).await;
        let (a, seen_a) = raw_server(move |_| principal_at(&format!("http://localhost:{b}/p/"))).await;
        let start = format!("http://127.0.0.1:{a}/");
        let found = discover("alex@exemple.org", "imap.exemple.org", "app-pass", Some(&start)).await;
        eprintln!("REVIEW2 named: {found:?}; a got {} request(s)", seen_a.lock().unwrap().len());
        assert!(!any_login(&seen_b), "the login went where a server not logged in named: {:?}", seen_b.lock().unwrap());
    }

    /// RED (review 2, note): IPv6 forms of this machine or a private network that `private` misses: IPv4-compatible
    /// (`::127.0.0.1`), NAT64's well-known prefix (`64:ff9b::/96`: a home router's NAT64 sends it on to 192.168.x),
    /// site-local (`fec0::/10`).
    #[test]
    fn review2_red_other_ipv6_forms_of_a_private_address_are_private() {
        for here in ["https://[::127.0.0.1]/", "https://[64:ff9b::192.168.1.1]/", "https://[fec0::1]/"] {
            assert!(private(&url::Url::parse(here).unwrap()), "{here}");
        }
    }

    /// RED (review 2, m9, theoretical): what a server could still read otherwise: « .. » and a space (Windows drops a
    /// name's trailing spaces and dots), fullwidth dots and slash « ．．／ » (Windows' best-fit, NFKC: « ../ »).
    #[test]
    fn review2_red_a_name_windows_or_unicode_folding_reads_as_steps_out_is_refused() {
        let cal = "https://dav.example/dav/calendars/alex/work/";
        for name in ["..%20%2F..%20%2Ffiles%2Fx.ics", "%EF%BC%8E%EF%BC%8E%EF%BC%8F%EF%BC%8E%EF%BC%8E%EF%BC%8Ffiles%EF%BC%8Fx.ics"] {
            assert_eq!(event_in(&format!("{cal}{name}"), cal), None, "{name}");
        }
    }

    /// m9, review 2: what else Windows or Unicode folding reads as steps out (dots and spaces only, a dot leader, an
    /// en quad, a division slash, a fullwidth backslash), refused; a real name with dots, spaces or other letters
    /// inside still passes.
    #[test]
    fn a_name_of_dots_and_spaces_or_folding_to_them_is_refused() {
        let cal = "https://dav.example/dav/calendars/alex/work/";
        for name in ["...", ".%20", "%20", "%20..", "..%20%5C..%20%5Cfiles", "%E2%80%A5%2Ffiles",
                     "..%E2%80%80%2F..%2Ffiles", "%EF%BC%8E%EF%BC%8E%2Ffiles", "x%E2%88%95y.ics", "x%EF%BC%BCy.ics"] {
            assert_eq!(event_in(&format!("{cal}{name}"), cal), None, "{name}");
        }
        for name in ["a..b.ics", "r%20one%20.ics", "...x.ics", "f%C3%AAte%20%C3%A0%20Paris.ics",
                     "%E6%97%A5%E6%9C%AC.ics"] {
            assert!(event_in(&format!("{cal}{name}"), cal).is_some(), "{name}");
        }
    }
}
