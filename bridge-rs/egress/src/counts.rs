//! Same on-disk windows as the Python relay. A whole reservation is synchronous on the local executor.
use crate::{
    log,
    policy::Config,
    reasons::{REGISTRY_DAY, REGISTRY_HOUR},
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

type Map<T> = BTreeMap<String, T>;
pub type Window = (f64, u64, String, u64);

#[derive(Default, Serialize, Deserialize)]
pub struct Day {
    day: String,
    since: f64,
    pub sent: u64,
    pub received: u64,
    pub connections: u64,
    pub download_logged: bool,
}

#[derive(Default)]
pub struct Counts {
    pub days: Map<Day>,
    minutes: Map<(f64, u64)>,
    pub registries: Map<Window>,
    saved: Option<Value>,
    date: String,
    midnight: i64,
}

fn now() -> f64 {
    Utc::now().timestamp_micros() as f64 / 1e6
}

fn write_json(path: &Path, value: &Value) -> io::Result<()> {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    let tmp = PathBuf::from(name);
    let _ = fs::remove_file(&tmp);
    let mut f =
        fs::OpenOptions::new().create_new(true).write(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&tmp)?;
    writeln!(f, "{value}")?;
    fs::rename(tmp, path)
}

impl Counts {
    fn tick(&mut self) -> f64 {
        let t = now();
        if t as i64 >= self.midnight || (t as i64) < self.midnight - 86400 {
            self.date = Utc::now().date_naive().to_string();
            self.midnight = (t as i64 / 86400 + 1) * 86400;
        }
        t
    }

    pub fn day(&mut self, a: &str) -> &mut Day {
        let t = self.tick();
        if self.days.get(a).is_none_or(|d| d.day != self.date) {
            if self.days.len() >= 4096 {
                self.days.clear();
            }
            self.days.insert(a.into(), Day { day: self.date.clone(), since: t, ..Day::default() });
        }
        self.days.get_mut(a).unwrap()
    }

    pub fn too_many(&mut self, a: &str, max: u64) -> bool {
        let t = now();
        if self.minutes.len() >= 4096 && !self.minutes.contains_key(a) {
            self.minutes.clear();
        }
        let w = self.minutes.entry(a.into()).or_default();
        if t - w.0 >= 60. {
            *w = (t, 0);
        }
        w.1 += 1;
        let over = max > 0 && w.1 > max;
        self.day(a).connections += 1;
        over
    }

    // None checks an opening. Some(n) reserves a chunk for both the address and the agent or neither.
    pub fn registry(&mut self, c: &Config, senders: &[String], size: Option<u64>) -> Option<&'static str> {
        let t = self.tick();
        let hour = c.limit("registry_hour");
        let day = c.limit("registry_day");
        if self.registries.len() > 4096 && senders.iter().any(|s| !self.registries.contains_key(s)) {
            self.registries.clear();
        }
        let mut over = None;
        for sender in senders {
            let w = self.registries.entry(sender.clone()).or_insert_with(|| (t, 0, self.date.clone(), 0));
            if t - w.0 >= 3600. {
                w.0 = t;
                w.1 = 0;
            }
            if w.2 != self.date {
                w.2 = self.date.clone();
                w.3 = 0;
            }
            let exceeds = |used: u64, limit: u64| match size {
                None => used >= limit,
                Some(n) => used.saturating_add(n) > limit,
            };
            if exceeds(w.1, hour) {
                if size.is_some() {
                    w.1 = w.1.max(hour);
                }
                over.get_or_insert(REGISTRY_HOUR);
            }
            if exceeds(w.3, day) {
                if size.is_some() {
                    w.3 = w.3.max(day);
                }
                over = Some(REGISTRY_DAY);
            }
        }
        if let (None, Some(n)) = (over, size) {
            for s in senders {
                let w = self.registries.get_mut(s).unwrap();
                w.1 += n;
                w.3 += n;
            }
        }
        over
    }

    pub fn load(&mut self, usage: &Path) {
        if usage.as_os_str().is_empty() {
            return;
        }
        self.tick();
        let path = usage.with_file_name("counts.json");
        let Ok(body) = fs::read(&path) else { return };
        let Ok(data) = serde_json::from_slice::<Value>(&body) else { return };
        if data["v"] != 1 || data["day"] != self.date {
            return;
        }
        if let Some(days) = data["days"].as_object() {
            for (name, d) in days.iter().filter(|(_, v)| v.is_object()) {
                let entry = self.day(name);
                if let Some(day) = d["day"].as_str() {
                    entry.day = day.into();
                }
                entry.since = d["since"].as_f64().unwrap_or(entry.since);
                entry.sent = d["sent"].as_u64().unwrap_or_default();
                entry.received = d["received"].as_u64().unwrap_or_default();
                entry.connections = d["connections"].as_u64().unwrap_or_default();
                entry.download_logged = d["download_logged"].as_bool().unwrap_or_default();
            }
        }
        if let Some(windows) = data["registries"].as_object() {
            for (s, w) in windows {
                if let Ok(window) = serde_json::from_value(w.clone()) {
                    self.registries.insert(s.clone(), window);
                }
            }
        }
        log(
            &format!("counts restored ({} agents, written at {})", self.days.len(), data["at"]),
            "START",
            &path.to_string_lossy(),
            None,
        );
    }

    pub fn save(&mut self, usage: &Path) {
        if usage.as_os_str().is_empty() {
            return;
        }
        let at = self.tick() as i64;
        let days: BTreeMap<_, _> = self.days.iter().filter(|(_, d)| d.day == self.date).collect();
        let windows: BTreeMap<_, _> = self.registries.iter().filter(|(_, w)| w.2 == self.date).collect();
        let mut state = json!({"v":1,"day":self.date,"days":days,"registries":windows});
        if self.saved.as_ref() == Some(&state) {
            return;
        }
        state["at"] = at.into();
        if write_json(&usage.with_file_name("counts.json"), &state).is_ok() {
            state.as_object_mut().unwrap().remove("at");
            self.saved = Some(state);
        }
    }

    pub fn usage(&mut self, path: &Path) {
        if path.as_os_str().is_empty() {
            return;
        }
        let at = self.tick() as i64;
        let agents: BTreeMap<_, _> = self
            .days
            .iter()
            .filter(|(_, d)| d.day == self.date)
            .map(|(name, d)| (name, json!({"sent":d.sent,"received":d.received,"connections":d.connections})))
            .collect();
        let _ = write_json(path, &json!({"day":self.date,"at":at,"agents":agents}));
    }
}
