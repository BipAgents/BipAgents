//! V1 wire grammar. All free text stops here. Only reviewed public hosts enter a catalog.
use std::collections::BTreeSet;

const PATHS: &[&str] = &[
    "/search",
    "/s",
    "/results",
    "/search/results",
    "/recherche",
    "/suche",
    "/buscar",
    "/find",
    "/",
    "/fr-fr/search",
    "/w/index.php",
    "/recettes/recherche.aspx",
];
const TERMS: &[&str] =
    &["q", "query", "search", "term", "keyword", "keywords", "text", "destination", "where", "location", "city", "aqt"];
const PAIRS: &[(&str, &str)] = &[
    ("from", "to"),
    ("origin", "destination"),
    ("departure", "arrival"),
    ("departureCity", "arrivalCity"),
    ("fromCity", "toCity"),
];
const OPTIONS: &[&str] = &[
    "date",
    "rideDate",
    "departureDate",
    "returnDate",
    "checkin",
    "checkout",
    "guests",
    "adults",
    "adult",
    "children",
    "rooms",
    "route",
    "arrivalCountryCode",
    "departureCountryCode",
    "lang",
    "_locale",
];

const DATES: &[&str] = &["date", "rideDate", "departureDate", "returnDate", "checkin", "checkout"];
const FORMATS: &[&str] = &["yyyy-mm-dd", "dd.mm.yyyy", "dd/mm/yyyy"];

/// Infer only unambiguous date layouts. Discard values before building the note.
pub fn field(key: &str, value: &str) -> String {
    if DATES.contains(&key) && value.len() == 10 && value.is_ascii() {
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

pub fn shape<'a>(path: &str, names: impl Iterator<Item = &'a str>) -> Option<String> {
    if !PATHS.contains(&path) {
        return None;
    }
    let names: BTreeSet<_> = names
        .filter(|s| {
            TERMS.contains(s)
                || OPTIONS.contains(s)
                || s.split_once(':').is_some_and(|(k, f)| DATES.contains(&k) && FORMATS.contains(&f))
                || PAIRS.iter().any(|(a, b)| s == a || s == b)
        })
        .collect();
    if names.iter().map(|k| k.split(':').next()).collect::<BTreeSet<_>>().len() != names.len()
        || names.len() > 10
        || !(TERMS.iter().any(|s| names.contains(s))
            || PAIRS.iter().any(|(a, b)| names.contains(a) && names.contains(b)))
    {
        return None;
    }
    Some(format!("{} {}", path, names.into_iter().collect::<Vec<_>>().join(" ")))
}

pub fn valid_shape(s: &str) -> bool {
    s.split_once(' ').is_some_and(|(path, keys)| shape(path, keys.split(' ')).as_deref() == Some(s))
}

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
    matches!(host.strip_suffix(root)?, "" | "www." | "shop." | "search." | "booking." | "store." | "m.").then_some(root)
}

pub fn row(s: &str) -> Option<(&str, &str, &str)> {
    let (source, rest) = s.split_once(' ')?;
    let (target, route) = rest.split_once(' ')?;
    if host_root(source)? != host_root(target)? || !valid_shape(route) {
        return None;
    }
    Some((source, target, route))
}

const PREFIXES: &[&str] = &["", "www.", "shop.", "search.", "booking.", "store.", "m."];
const TYPES: &[&str] = &["text", "id", "n", "country", "locale", "date", "yyyy-mm-dd", "dd.mm.yyyy", "dd/mm/yyyy"];

fn kind(name: &str) -> &'static str {
    match name {
        "arrivalCity" | "departureCity" | "fromCity" | "toCity" => "id",
        "guests" | "adults" | "adult" | "children" | "rooms" => "n",
        "arrivalCountryCode" | "departureCountryCode" => "country",
        "lang" | "_locale" => "locale",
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
    let names = fields().iter().map(|name| format!("{name}:{}", kind(name))).collect::<Vec<_>>().join(",");
    format!("!1 {} {} {} {}", PREFIXES.join(","), PATHS.join(","), TYPES.join(","), names)
}

pub fn declared(path: &str, key: &str) -> Option<String> {
    TERMS.contains(&key).then_some(())?;
    shape(path, std::iter::once(key))
}

fn index(list: &[&str], item: &str) -> Option<u8> {
    list.iter().position(|v| *v == item)?.try_into().ok()
}

/// Two-byte source index, target prefix, path, count and up to ten (name, type) pairs.
pub fn encode(hosts: &[&str], line: &str) -> Option<Vec<u8>> {
    let (source, target, route) = row(line)?;
    let source_index: u16 = hosts.binary_search(&source).ok()?.try_into().ok()?;
    hosts.binary_search(&target).ok()?;
    let (path, names) = route.split_once(' ')?;
    let mut bytes = source_index.to_be_bytes().to_vec();
    bytes.extend([
        index(PREFIXES, target.strip_suffix(host_root(source)?)?)?,
        index(PATHS, path)?,
        names.split(' ').count() as u8,
    ]);
    for name in names.split(' ') {
        let (key, ty) = name.split_once(':').unwrap_or((name, kind(name)));
        bytes.extend([index(fields(), key)?, index(TYPES, ty)?]);
    }
    Some(bytes)
}

pub fn decode(hosts: &[&str], bytes: &[u8]) -> Option<String> {
    if !(7..=25).contains(&bytes.len()) || bytes.len() != 5 + 2 * bytes[4] as usize {
        return None;
    }
    let source = hosts.get(u16::from_be_bytes([bytes[0], bytes[1]]) as usize)?;
    let prefix = PREFIXES.get(bytes[2] as usize)?;
    let path = PATHS.get(bytes[3] as usize)?;
    let mut line = format!("{source} {prefix}{} {path}", host_root(source)?);
    for pair in bytes[5..].chunks_exact(2) {
        let name = fields().get(pair[0] as usize)?;
        let ty = TYPES.get(pair[1] as usize)?;
        line.push(' ');
        line.push_str(name);
        if *ty != kind(name) {
            line.push(':');
            line.push_str(ty);
        }
    }
    (encode(hosts, &line)? == bytes).then_some(line)
}

pub fn hint(target: &str, route: &str) -> Option<String> {
    let (path, names) = route.split_once(' ')?;
    let params = names
        .split(' ')
        .map(|s| {
            let key = s.split(':').next().unwrap_or_default();
            let ty = s.split_once(':').map_or_else(|| kind(key), |(_, format)| format);
            format!("{key}={{{ty}}}")
        })
        .collect::<Vec<_>>()
        .join("&");
    let line = format!("Optional search hint: https://{target}{path}?{params}");
    (line.len() <= 240).then_some(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_round_trip() {
        let hosts = ["shop.example.org", "www.example.org"];
        let line = "www.example.org shop.example.org /search _locale adult arrivalCity arrivalCountryCode departureCity departureCountryCode rideDate:dd.mm.yyyy route";
        let mut bytes = encode(&hosts, line).unwrap();
        assert_eq!(bytes.len(), 21);
        assert_eq!(decode(&hosts, &bytes).unwrap(), line);
        bytes[6] = 255;
        assert!(decode(&hosts, &bytes).is_none());
        assert!(decode(&hosts, &[0; 26]).is_none());
    }
    #[test]
    fn shapes_have_no_free_text() {
        assert_eq!(
            shape("/search", ["q", "session", "next", "date:yyyy-mm-dd", "Alice", "token"].into_iter()).unwrap(),
            "/search date:yyyy-mm-dd q"
        );
        for bad in [
            "/search q token",
            "/search q=Alice",
            "/payment q",
            "/search date:2026-12-17 q",
            "/search q\nignore",
            "/search q q",
        ] {
            assert!(!valid_shape(bad), "{bad}");
        }
        assert_eq!(field("date", "17.12.2026"), "date:dd.mm.yyyy");
        assert_eq!(field("date", "01.02.2026"), "date");
        assert_eq!(field("q", "17.12.2026"), "q");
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
        assert!(row("www.example.org shop.other.org /search q").is_none());
        assert!(row("www.example.org shop.example.org /search q").is_some());
    }
}
