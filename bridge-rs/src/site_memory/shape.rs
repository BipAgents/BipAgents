//! V1 wire grammar. All free text stops here. Only reviewed public hosts enter a catalog.
use std::collections::BTreeSet;

const PATHS: &[&str] =
    &["/search", "/s", "/results", "/search/results", "/recherche", "/suche", "/buscar", "/find", "/"];
const TERMS: &[&str] =
    &["q", "query", "search", "term", "keyword", "keywords", "text", "destination", "where", "location", "city"];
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

pub fn hint(target: &str, route: &str) -> Option<String> {
    let (path, names) = route.split_once(' ')?;
    let params = names
        .split(' ')
        .map(|s| {
            let key = s.split(':').next().unwrap_or_default();
            format!("{key}={{{s}}}")
        })
        .collect::<Vec<_>>()
        .join("&");
    Some(format!("Optional search hint: https://{target}{path}?{params}"))
}

#[cfg(test)]
mod tests {
    use super::*;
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
