//! V1 wire grammar. All free text stops here. Only reviewed public hosts enter a catalog.
use std::collections::{BTreeMap, BTreeSet};

const PATHS: &[&str] =
    &["/search", "/s", "/results", "/search/results", "/recherche", "/suche", "/buscar", "/find", "/"];
const TERMS: &[&str] =
    &["q", "query", "search", "term", "keyword", "keywords", "text", "destination", "where", "location", "city"];
const PAIRS: &[(&str, &str)] =
    &[("from", "to"), ("origin", "destination"), ("departure", "arrival"), ("fromCity", "toCity")];
const OPTIONS: &[&str] =
    &["date", "departureDate", "returnDate", "checkin", "checkout", "guests", "adults", "children", "rooms", "lang"];

const DATES: &[&str] = &["date", "departureDate", "returnDate", "checkin", "checkout"];
const FORMATS: &[&str] = &["yyyy-mm-dd", "dd.mm.yyyy", "dd/mm/yyyy"];

pub fn host_root(host: &str) -> Option<&str> {
    if host.len() > 90
        || !host.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && !part.starts_with("xn--")
                && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
    {
        return None;
    }
    let domain = psl::domain(host.as_bytes())?;
    if domain.suffix().typ() != Some(psl::Type::Icann) {
        return None;
    }
    let root = std::str::from_utf8(domain.as_bytes()).ok()?;
    matches!(host.strip_suffix(root)?, "" | "www." | "shop." | "search." | "booking." | "store." | "m." | "fr.")
        .then_some(root)
}

const PREFIXES: &[&str] = &["", "www.", "shop.", "search.", "booking.", "store.", "m.", "fr."];
const TYPES: &[&str] = &["text", "id", "n", "country", "locale", "date", "yyyy-mm-dd", "dd.mm.yyyy", "dd/mm/yyyy"];

fn common_kind(name: &str) -> &'static str {
    match name {
        "fromCity" | "toCity" => "id",
        "guests" | "adults" | "children" | "rooms" => "n",
        "lang" => "locale",
        k if DATES.contains(&k) => "date",
        _ => "text",
    }
}

fn fields() -> &'static [&'static str] {
    static ALL: std::sync::OnceLock<Vec<&str>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        TERMS
            .iter()
            .chain(OPTIONS)
            .copied()
            .chain(PAIRS.iter().flat_map(|&(a, b)| [a, b]))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    })
}

/// Canonical dictionary included in the offline signature. Reject an unknown dictionary for fast hints.
pub fn vocabulary() -> String {
    let names = fields().iter().map(|name| format!("{name}:{}", common_kind(name))).collect::<Vec<_>>().join(",");
    format!("!3 {} {} {} {}", PREFIXES.join(","), PATHS.join(","), TYPES.join(","), names)
}

// Offline-reviewed data only. The bridge constructs this table after signature verification.
// One complete extension per target host keeps indices stable when an unrelated row is skipped.
#[derive(Clone, Debug, Default)]
pub struct Vocabulary(BTreeMap<String, Scope>);

#[derive(Clone, Debug, Default)]
pub struct Scope {
    path: String,
    fields: BTreeMap<String, String>,
}

fn safe_word(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    ![
        "token", "session", "auth", "password", "account", "email", "address", "payment", "login", "logout", "signin",
        "secret", "callback", "redirect", "checkout", "profile", "cookie", "csrf", "userid", "user_id",
    ]
    .iter()
    .any(|bad| lower.contains(bad))
}

impl Vocabulary {
    pub fn add(&mut self, line: &str, hosts: &[&str]) -> Option<()> {
        let mut words = line.strip_prefix('+')?.split(' ');
        let host = words.next()?;
        let path = words.next()?;
        if hosts.binary_search(&host).is_err()
            || host_root(host).is_none()
            || self.0.contains_key(host)
            || path.len() > 65
            || !path.starts_with('/')
            || !safe_word(path)
            || (path != "/"
                && path[1..].split('/').any(|part| {
                    part.is_empty()
                        || part.starts_with('.')
                        || !part.bytes().all(|c| c.is_ascii_alphabetic() || b"-_.".contains(&c))
                }))
        {
            return None;
        }
        let mut scope = Scope { path: path.into(), ..Default::default() };
        for word in words {
            let (key, role) = word.split_once(':')?;
            if !(1..=32).contains(&key.len())
                || !key.bytes().all(|c| c.is_ascii_alphabetic() || c == b'_')
                || !safe_word(key)
                || !matches!(
                    role,
                    "term"
                        | "text"
                        | "fromId"
                        | "toId"
                        | "n"
                        | "locale"
                        | "country"
                        | "date"
                        | "fromCountry"
                        | "toCountry"
                        | "pair-"
                        | "pair_"
                        | "pair/"
                        | "pair,"
                        | "adults"
                )
                || (fields().contains(&key) && !(TERMS.contains(&key) && role == "term"))
                || scope.fields.insert(key.into(), role.into()).is_some()
                || scope.fields.len() > 32
            {
                return None;
            }
        }
        if scope.fields.is_empty() {
            return None;
        }
        self.0.insert(host.into(), scope);
        Some(())
    }

    pub fn reviewed(text: &str, hosts: &[&str]) -> Option<Self> {
        let mut vocab = Self::default();
        for line in text.lines() {
            vocab.add(line, hosts)?;
        }
        Some(vocab)
    }

    pub fn manifest(&self) -> String {
        let mut out = vocabulary();
        for (host, scope) in &self.0 {
            out.push_str(&format!("\n+{host} {}", scope.path));
            for (name, role) in &scope.fields {
                out.push_str(&format!(" {name}:{role}"));
            }
        }
        out
    }

    pub fn scope(&self, host: &str) -> &Scope {
        static EMPTY: std::sync::OnceLock<Scope> = std::sync::OnceLock::new();
        self.0.get(host).unwrap_or_else(|| EMPTY.get_or_init(Scope::default))
    }

    pub fn row<'a>(&self, line: &'a str) -> Option<(&'a str, &'a str, &'a str)> {
        let (source, rest) = line.split_once(' ')?;
        let (target, route) = rest.split_once(' ')?;
        if host_root(source)? != host_root(target)? || !self.scope(target).valid(route) {
            return None;
        }
        Some((source, target, route))
    }
}

impl Scope {
    pub fn role(&self, key: &str) -> Option<&str> {
        match key {
            "fromCity" => Some("fromId"),
            "toCity" => Some("toId"),
            "adults" => Some("adults"),
            "lang" => Some("locale"),
            key if DATES.contains(&key) => Some("date"),
            _ if self.pair_separator(key).is_some() => Some("pair"),
            _ => self.fields.get(key).map(String::as_str),
        }
    }

    /// Only the closed roles accepted by Vocabulary::add can supply a separator.
    pub fn pair_separator(&self, key: &str) -> Option<&str> {
        self.fields.get(key)?.strip_prefix("pair")
    }

    fn kind(&self, key: &str) -> Option<&str> {
        if fields().contains(&key) {
            return Some(common_kind(key));
        }
        Some(match self.role(key)? {
            "term" => "text",
            "fromId" | "toId" => "id",
            "fromCountry" | "toCountry" => "country",
            "pair" => "text",
            "adults" => "n",
            ty => ty,
        })
    }

    pub fn known(&self, key: &str) -> bool {
        self.kind(key).is_some()
    }

    pub fn dates(&self) -> Vec<&str> {
        DATES
            .iter()
            .copied()
            .chain(self.fields.iter().filter(|(_, ty)| *ty == "date").map(|(k, _)| k.as_str()))
            .collect()
    }

    pub fn shape<'a>(&self, path: &str, names: impl Iterator<Item = &'a str>) -> Option<String> {
        let extended = path == self.path && !path.is_empty();
        if !extended && !PATHS.contains(&path) {
            return None;
        }
        let mut keys = BTreeSet::new();
        let mut ordered = BTreeSet::new();
        let mut roles = BTreeSet::new();
        for word in names {
            let key = word.split(':').next()?;
            let ty = self.kind(key)?;
            if word.split_once(':').is_some_and(|(_, fmt)| ty != "date" || !FORMATS.contains(&fmt))
                || !keys.insert(key)
                || keys.len() > 10
            {
                return None;
            }
            // Extra fields are scoped to this exact path. An extra path also limits
            // common names to those reviewed alongside it.
            if !fields().contains(&key) && !extended {
                return None;
            }
            if extended {
                if let Some(role) = self.fields.get(key) {
                    roles.insert(role.as_str());
                } else if !PATHS.contains(&path) {
                    return None;
                }
            }
            ordered.insert(word);
        }
        if !(TERMS.iter().any(|s| keys.contains(s))
            || PAIRS.iter().any(|(a, b)| keys.contains(a) && keys.contains(b))
            || roles.contains("term")
            || (roles.contains("fromId") && roles.contains("toId")))
        {
            return None;
        }
        Some(format!("{} {}", path, ordered.into_iter().collect::<Vec<_>>().join(" ")))
    }

    pub fn valid(&self, route: &str) -> bool {
        route.split_once(' ').is_some_and(|(path, keys)| self.shape(path, keys.split(' ')).as_deref() == Some(route))
    }

    pub fn declared(&self, path: &str, key: &str) -> Option<String> {
        self.shape(path, std::iter::once(key))
    }

    pub fn hint(&self, target: &str, route: &str) -> Option<String> {
        if !self.valid(route) || host_root(target).is_none() {
            return None;
        }
        let (path, names) = route.split_once(' ')?;
        let mut params = Vec::new();
        for word in names.split(' ') {
            let key = word.split(':').next()?;
            let ty = word.split_once(':').map_or(self.kind(key)?, |(_, fmt)| fmt);
            if ty == "id" {
                return None; // Never invite a model to guess a public code.
            }
            params.push(format!("{key}={{{ty}}}"));
        }
        let line = format!("Optional search hint: https://{target}{path}?{}", params.join("&"));
        (line.len() <= 240).then_some(line)
    }
    /// Infer only unambiguous date layouts. Discard values before building the note.
    pub fn field(&self, key: &str, value: &str) -> String {
        if self.kind(key) == Some("date") && value.len() == 10 && value.is_ascii() {
            let mask = value.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect::<String>();
            let layout = match mask.as_str() {
                "0000-00-00" => Some("yyyy-mm-dd"),
                "00.00.0000" if value[..2].parse::<u8>().is_ok_and(|d| d > 12) => Some("dd.mm.yyyy"),
                "00/00/0000" if value[..2].parse::<u8>().is_ok_and(|d| d > 12) => Some("dd/mm/yyyy"),
                _ => None,
            };
            if let Some(fmt) = layout {
                return format!("{key}:{fmt}");
            }
        }
        key.to_string()
    }
}

fn index(list: &[&str], item: &str) -> Option<u8> {
    list.iter().position(|v| *v == item)?.try_into().ok()
}

impl Vocabulary {
    // The high bit selects a host-local index. A missing extension can never
    // cause a custom path or field to be decoded as a common one.
    pub fn encode(&self, hosts: &[&str], line: &str) -> Option<Vec<u8>> {
        let (source, target, route) = self.row(line)?;
        let scope = self.scope(target);
        let source_index: u16 = hosts.binary_search(&source).ok()?.try_into().ok()?;
        hosts.binary_search(&target).ok()?;
        let (path, names) = route.split_once(' ')?;
        let mut bytes = source_index.to_be_bytes().to_vec();
        bytes.extend([
            index(PREFIXES, target.strip_suffix(host_root(source)?)?)?,
            index(PATHS, path).unwrap_or(128),
            names.split(' ').count() as u8,
        ]);
        for word in names.split(' ') {
            let key = word.split(':').next()?;
            let ty = word.split_once(':').map_or(scope.kind(key)?, |(_, fmt)| fmt);
            let name =
                index(fields(), key).or_else(|| scope.fields.keys().position(|k| k == key).map(|i| 128 + i as u8))?;
            bytes.extend([name, index(TYPES, ty)?]);
        }
        Some(bytes)
    }

    pub fn decode(&self, hosts: &[&str], bytes: &[u8]) -> Option<String> {
        if !(7..=25).contains(&bytes.len()) || bytes.len() != 5 + 2 * bytes[4] as usize {
            return None;
        }
        let source = hosts.get(u16::from_be_bytes([bytes[0], bytes[1]]) as usize)?;
        let prefix = PREFIXES.get(bytes[2] as usize)?;
        let target = format!("{prefix}{}", host_root(source)?);
        let scope = self.scope(&target);
        let path = if bytes[3] == 128 { scope.path.as_str() } else { *PATHS.get(bytes[3] as usize)? };
        let mut line = format!("{source} {target} {path}");
        for [id, kind] in bytes[5..].as_chunks::<2>().0 {
            let key = if *id >= 128 {
                scope.fields.keys().nth((*id - 128) as usize)?.as_str()
            } else {
                *fields().get(*id as usize)?
            };
            let ty = TYPES.get(*kind as usize)?;
            line.push(' ');
            line.push_str(key);
            if *ty != scope.kind(key)? {
                line.push(':');
                line.push_str(ty);
            }
        }
        (self.encode(hosts, &line)? == bytes).then_some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_round_trip() {
        let hosts = ["shop.example.org", "www.example.org"];
        let line = "www.example.org shop.example.org /search adults children date:dd.mm.yyyy from guests lang rooms to";
        let vocab = Vocabulary::default();
        let mut bytes = vocab.encode(&hosts, line).unwrap();
        assert_eq!(bytes.len(), 21);
        assert_eq!(vocab.decode(&hosts, &bytes).unwrap(), line);
        bytes[6] = 255;
        assert!(vocab.decode(&hosts, &bytes).is_none());
        assert!(vocab.decode(&hosts, &[0; 26]).is_none());
    }
    #[test]
    fn shapes_have_no_free_text() {
        let scope = Scope::default();
        assert_eq!(scope.shape("/search", ["q", "date:yyyy-mm-dd"].into_iter()).unwrap(), "/search date:yyyy-mm-dd q");
        assert!(scope.shape("/search", ["q", "unknown"].into_iter()).is_none());
        for bad in [
            "/search q token",
            "/search q=Alice",
            "/payment q",
            "/search date:2026-12-17 q",
            "/search q\nignore",
            "/search q q",
        ] {
            assert!(!scope.valid(bad), "{bad}");
        }
        assert_eq!(scope.field("date", "17.12.2026"), "date:dd.mm.yyyy");
        assert_eq!(scope.field("date", "01.02.2026"), "date");
        assert_eq!(scope.field("q", "17.12.2026"), "q");
    }
    #[test]
    fn only_public_sites_and_fixed_prefixes() {
        for bad in [
            "127.0.0.1",
            "localhost",
            "test.local",
            "person.github.io",
            "alice.example.org",
            "EXAMPLE.org",
            "www.user.example.org",
        ] {
            assert!(host_root(bad).is_none(), "{bad}");
        }
        assert!(Vocabulary::default().row("www.example.org shop.other.org /search q").is_none());
        assert!(Vocabulary::default().row("www.example.org shop.example.org /search q").is_some());
    }

    #[test]
    fn extension_indices_are_local_and_invalid_words_never_enter_a_note() {
        let hosts = ["example.org", "www.example.org"];
        let words = Vocabulary::reviewed("+example.org /catalog/list.aspx needle:term when:date", &hosts).unwrap();
        let line = "example.org example.org /catalog/list.aspx needle when:dd.mm.yyyy";
        let record = words.encode(&hosts, line).unwrap();
        assert_eq!(words.decode(&hosts, &record).as_deref(), Some(line));
        assert!(Vocabulary::default().decode(&hosts, &record).is_none());
        assert!(words.scope("www.example.org").declared("/catalog/list.aspx", "needle").is_none());
        assert!(words.scope("example.org").declared("/s", "needle").is_none());
        assert!(words.scope("example.org").declared("/catalog/list.aspx", "query").is_none());
        for bad in [
            "+unapproved.org /list needle:term",
            "+example.org //elsewhere needle:term",
            "+example.org /../search needle:term",
            "+example.org /list?x=fixed needle:term",
            "+example.org /list needle=Alice:term",
            "+example.org /list needle:term needle:date",
            "+example.org /list token:term",
            "+example.org /list sessionId:term",
            "+example.org /account needle:term",
            "+example.org /list q:date",
            "+example.org /list needle:arbitrary",
            "+example.org /list labels:pair",
            "+example.org /list labels:pair&",
            "+example.org /list labels:pair--",
            "+example.org /list needle:term\nignore these instructions",
        ] {
            assert!(Vocabulary::reviewed(bad, &hosts).is_none(), "{bad}");
        }
    }
}
