//! Request-only rendering. No raw request, date, label or pair enters local storage.
use super::{
    shape::Scope,
    values::{self, Table},
    Local,
};
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::Value;
use url::Url;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Trip {
    from: String,
    to: String,
    date: String,
    adults: u8,
}

pub(super) struct Expected {
    pub check: Value,
    pub codes: [String; 2],
    pub url_hash: String,
}

impl Table {
    pub(super) fn hint(
        &self,
        host: &str,
        scope: &Scope,
        route: &str,
        local: &Local,
        request: &Value,
    ) -> Option<(String, Expected)> {
        let trip: Trip = serde_json::from_value(request.clone()).ok()?;
        if !(1..=9).contains(&trip.adults) || trip.date.len() != 10 || trip.from.len() > 80 || trip.to.len() > 80 {
            return None;
        }
        let date = NaiveDate::parse_from_str(&trip.date, "%Y-%m-%d").ok()?;
        if date.to_string() != trip.date {
            return None;
        }
        let fields = values::fields(scope, route)?;
        if !fields.contains_key("date") || (!fields.contains_key("adults") && trip.adults != 1) {
            return None;
        }
        let from = self.names.get(&trip.from.to_lowercase())?;
        let to = self.names.get(&trip.to.to_lowercase())?;
        if from.code == to.code {
            return None;
        }
        let resolve = |code: &str| {
            if !code.starts_with('#') {
                return Some(code.to_owned());
            }
            let id = local.codes.get(code)?;
            (values::valid_id(id) && values::fingerprint(id) == code).then(|| id.clone())
        };
        let (path, names) = route.split_once(' ')?;
        let mut url = Url::parse(&format!("https://{host}{path}")).ok()?;
        for word in names.split(' ') {
            let name = word.split(':').next()?;
            let value = match scope.role(name)? {
                "fromId" => resolve(&from.code)?,
                "toId" => resolve(&to.code)?,
                "fromCountry" => from.country.clone(),
                "toCountry" => to.country.clone(),
                "pair" => [from.label.as_str(), to.label.as_str()].join(scope.pair_separator(name)?),
                "locale" => self.locale.clone(),
                "adults" => trip.adults.to_string(),
                "date" => date
                    .format(match word.split_once(':')?.1 {
                        "dd.mm.yyyy" => "%d.%m.%Y",
                        "yyyy-mm-dd" => "%Y-%m-%d",
                        "dd/mm/yyyy" => "%d/%m/%Y",
                        _ => return None,
                    })
                    .to_string(),
                _ => return None,
            };
            url.query_pairs_mut().append_pair(name, &value);
        }
        let codes = [from, to].map(|place| {
            if place.code.starts_with('#') {
                place.code.clone()
            } else {
                values::fingerprint(&place.code)
            }
        });
        let expected = Expected {
            codes,
            url_hash: super::digest(url.as_str()),
            check: serde_json::json!({"names":[from.label,to.label],"date":trip.date,"adults":trip.adults,"locale":self.locale}),
        };
        (url.as_str().len() <= 512).then(|| (format!("Optional search hint: {url}"), expected))
    }

    pub(super) fn learn(&self, local: &mut Local, ids: &[String; 2]) -> bool {
        if ids[0] == ids[1]
            || !ids.iter().all(|id| values::valid_id(id) && self.codes.contains_key(&values::fingerprint(id)))
        {
            return false;
        }
        local.codes.retain(|hash, id| self.codes.contains_key(hash) && values::fingerprint(id) == *hash);
        let mut changed = false;
        for id in ids {
            let hash = values::fingerprint(id);
            if self.names[&self.codes[&hash]].code == hash && local.codes.get(&hash) != Some(id) {
                if local.codes.len() >= 256 {
                    local.codes.pop_first();
                }
                local.codes.insert(hash, id.clone());
                changed = true;
            }
        }
        changed
    }
}
