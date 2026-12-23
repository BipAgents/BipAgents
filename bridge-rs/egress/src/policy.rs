//! Inputs atomically replaced by the bridge. Never keep stale credentials on a failed reload.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    io::{self, Write},
    net::{IpAddr, Ipv4Addr, UdpSocket},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::PathBuf,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

pub fn normal(host: &str) -> String {
    host.trim().trim_end_matches('.').to_lowercase()
}

fn get(name: &str) -> String {
    env::var(name).unwrap_or_default()
}
fn list(name: &str) -> HashSet<String> {
    get(name).split(',').map(normal).filter(|s| !s.is_empty()).collect()
}

#[derive(Default)]
pub struct File<T> {
    path: String,
    stamp: Option<(i64, i64, u64, u64)>,
    pub data: T,
}

impl<T: Default> File<T> {
    fn new(name: &str) -> Self {
        Self { path: get(name), ..Self::default() }
    }
    fn reload(&mut self, parse: impl FnOnce(Vec<u8>) -> T) {
        if self.path.is_empty() {
            return;
        }
        let stamp = fs::metadata(&self.path).ok().map(|m| (m.mtime(), m.mtime_nsec(), m.len(), m.ino()));
        if self.stamp != stamp {
            self.stamp = stamp;
            self.data = fs::read(&self.path).map(parse).unwrap_or_default();
        }
    }
}

#[derive(Default)]
pub struct Config {
    pub policy: File<Value>,
    block: File<HashSet<String>>,
    danger: File<Vec<u8>>,
    pub registries: HashSet<String>,
    pub browsers: HashSet<String>,
    pub strict: HashSet<String>,
    pub sandboxes: HashSet<String>,
    pub exit: String,
    pub reports: String,
    pub usage: PathBuf,
    pub wait: Duration,
    asked: HashMap<String, Instant>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Network {
    pub browser: bool,
    pub sandbox: bool,
    pub strict: bool,
}

impl Config {
    pub fn from_env() -> Self {
        Self {
            policy: File::new("BIP_POLICY"),
            block: File::new("BIP_BLOCKLIST"),
            danger: File::new("BIP_DANGER"),
            registries: list("BIP_ALLOW"),
            browsers: list("BIP_BROWSERS"),
            strict: list("BIP_STRICT"),
            sandboxes: list("BIP_SANDBOXES"),
            exit: get("BIP_EXIT_SOCK"),
            reports: get("BIP_REPORTS"),
            usage: get("BIP_USAGE").into(),
            wait: Duration::try_from_secs_f64(get("BIP_WHO_WAIT").parse().unwrap_or(8.0)).unwrap_or_default(),
            ..Self::default()
        }
    }

    pub fn path(&self) -> &str {
        &self.policy.path
    }
    pub fn refresh(&mut self) {
        self.policy.reload(|body| serde_json::from_slice(&body).unwrap_or_default());
    }

    pub fn network(&self, local: &str) -> Network {
        let browser = self.browsers.contains(local);
        Network { browser, sandbox: !browser && self.sandboxes.contains(local), strict: self.strict.contains(local) }
    }

    pub fn limit(&self, name: &str) -> u64 {
        self.policy.data["limits"][name].as_u64().unwrap_or(match name {
            "registry_hour" => 6 * 1024 * 1024,
            "registry_day" => 24 * 1024 * 1024,
            _ => 0,
        })
    }

    pub fn connector(&self, agent: Option<&str>) -> bool {
        agent.is_some_and(|a| self.policy.data["agents"][a]["connector"] == true)
    }

    pub fn who(&self, auth: &str) -> Option<String> {
        let (scheme, value) = auth.trim().split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("basic") {
            return None;
        }
        let plain = String::from_utf8(STANDARD.decode(value.trim()).ok()?).ok()?;
        let (name, token) = plain.split_once(':')?;
        let key = self.policy.data["agents"][name]["key"].as_str()?;
        let digest = hex::encode(Sha256::digest(token));
        (!token.is_empty() && bool::from(digest.as_bytes().ct_eq(key.as_bytes()))).then(|| name.into())
    }

    pub fn identity(&self, net: Network, peer: &str, auth: &str) -> Option<String> {
        if net.browser || net.sandbox {
            let group = if net.browser { "browsers" } else { "sandboxes" };
            let name = self.policy.data[group][peer].as_str()?;
            return (self.policy.data["agents"][name].is_object() && !(net.sandbox && self.connector(Some(name))))
                .then(|| name.into());
        }
        let name = self.who(auth)?;
        (self.sandboxes.is_empty() || (net.strict && self.connector(Some(&name)))).then_some(name)
    }

    pub fn ask(&mut self, peer: &str) {
        if self.asked.get(peer).is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
            return;
        }
        if self.asked.len() > 4096 {
            self.asked.clear();
        }
        self.asked.insert(peer.into(), Instant::now());
        if self.reports.is_empty() || fs::metadata(&self.reports).is_ok_and(|m| m.len() > 256 * 1024) {
            return;
        }
        let row = json!({"kind":"who","address":peer,"at":chrono::Utc::now().timestamp()});
        if let Ok(mut f) = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.reports)
        {
            let _ = f.write_all(format!("{row}\n").as_bytes());
        }
    }

    pub fn allowed(&self, host: &str, port: u16, wanted: u16, agent: Option<&str>, net: Network) -> bool {
        if port != wanted {
            return false;
        }
        if net.strict || self.connector(agent) {
            if !self.connector(agent) || wanted != 443 {
                return false;
            }
            return self.policy.data["agents"][agent.unwrap()]["hosts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|p| {
                    let p = normal(p);
                    match p.strip_prefix("*.") {
                        Some(base) => host.len() > base.len() + 1 && under(host, base),
                        None => host == p,
                    }
                });
        }
        self.registries.contains(host) || (agent.is_some() && (wanted == 443 || net.browser) && !local_name(host))
    }

    pub fn blocked(&mut self, host: &str) -> bool {
        self.block.reload(|body| {
            String::from_utf8_lossy(&body)
                .lines()
                .map(|s| normal(s.split('#').next().unwrap()))
                .filter(|s| !s.is_empty() && !s.contains(' '))
                .collect()
        });
        parents(host).any(|s| self.block.data.contains(s))
    }

    pub fn dangerous(&mut self, host: &str) -> bool {
        self.danger.reload(|body| body);
        let bytes = &self.danger.data;
        let (hashes, _) = bytes.as_chunks::<8>();
        !hashes.is_empty()
            && parents(host).any(|s| {
                let digest = Sha256::digest(s);
                hashes.binary_search_by(|h| h[..].cmp(&digest[..8])).is_ok()
            })
    }

    pub fn phone(&self, host: &str, agent: Option<&str>) -> bool {
        let Some(name) = agent else { return false };
        if self.exit.is_empty() || self.connector(agent) {
            return false;
        }
        for r in self.policy.data["agents"][name]["phone"].as_array().into_iter().flatten() {
            let site = normal(r["site"].as_str().unwrap_or_default());
            if !site.is_empty() && under(host, &site) {
                let sub = host.strip_suffix(&site).unwrap().trim_end_matches('.');
                return !(r["minimal"] == true && STATIC_LABELS.contains(&sub.rsplit('.').next().unwrap()));
            }
        }
        false
    }

    pub fn route_changed(&self, host: &str, agent: Option<&str>, phone: bool) -> bool {
        agent.is_some() && self.phone(host, agent) != phone
    }

    // A replacement keeps its IP but changes MAC. Trigger ARP on this link only.
    pub fn refresh_neighbors(&self) {
        self.announce_with(|addr, (level, option, on)| {
            let socket = UdpSocket::bind(addr)?;
            // SAFETY: socket owns a valid descriptor and on lives across setsockopt.
            let rc = unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    level,
                    option,
                    std::ptr::from_ref(&on).cast(),
                    std::mem::size_of_val(&on) as _,
                )
            };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
            socket.set_nonblocking(true)?;
            Ok(move |bytes: &[u8], peer| socket.send_to(bytes, peer))
        });
    }

    pub fn announce_with<F>(&self, mut bind: impl FnMut((Ipv4Addr, u16), (i32, i32, i32)) -> io::Result<F>)
    where
        F: FnMut(&[u8], (Ipv4Addr, u16)) -> io::Result<usize>,
    {
        for local in self.browsers.iter().filter_map(|s| s.parse::<Ipv4Addr>().ok()) {
            let Ok(mut send) = bind((local, 0), (libc::SOL_SOCKET, libc::SO_DONTROUTE, 1)) else { continue };
            for peer in self.neighbors(local) {
                let _ = send(&[], (peer, 9));
            }
        }
    }

    pub fn neighbors(&self, local: Ipv4Addr) -> impl Iterator<Item = Ipv4Addr> + '_ {
        self.policy.data["browsers"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.keys())
            .filter_map(|s| s.parse::<Ipv4Addr>().ok())
            .filter(move |ip| ip.octets()[..3] == local.octets()[..3] && (10..=250).contains(&ip.octets()[3]))
    }
}

const STATIC_LABELS: [&str; 18] = [
    "assets", "static", "statics", "cdn", "img", "images", "image", "media", "medias", "fonts", "font", "css", "js",
    "pics", "photos", "thumbs", "video", "videos",
];

fn under(host: &str, base: &str) -> bool {
    host == base || host.strip_suffix(base).is_some_and(|s| s.ends_with('.'))
}

fn parents(host: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(host), |s| s.split_once('.').map(|(_, tail)| tail)).take_while(|s| s.contains('.'))
}

pub fn local_name(host: &str) -> bool {
    let Some((_, last)) = host.rsplit_once('.') else { return true };
    host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok()
        || matches!(
            last,
            "localhost" | "local" | "internal" | "lan" | "home" | "arpa" | "test" | "invalid" | "localdomain"
        )
        || (!last.chars().all(char::is_alphabetic) && !last.starts_with("xn--"))
}

pub fn suspect(host: &str) -> bool {
    let mut random = 0;
    for label in host.split('.').filter(|s| s.len() >= 25) {
        let mut counts = [0usize; 256];
        for b in label.bytes() {
            counts[b as usize] += 1;
        }
        let n = label.len();
        let entropy: f64 = counts.iter().filter(|&&c| c > 0).map(|&c| c as f64 / n as f64).map(|p| -p * p.log2()).sum();
        if entropy > 3.5
            && (label.bytes().filter(u8::is_ascii_digit).count() * 10 >= n
                || label.bytes().filter(|b| b"aeiou".contains(b)).count() * 5 < n)
        {
            random += 1;
            if n >= 40 || random >= 3 {
                return true;
            }
        }
    }
    false
}
#[cfg(test)]
impl Config {
    pub fn set_block(&mut self, path: PathBuf) {
        self.block.path = path.to_string_lossy().into();
    }
    pub fn set_danger(&mut self, path: PathBuf) {
        self.danger.path = path.to_string_lossy().into();
    }
}
