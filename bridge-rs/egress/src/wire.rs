use crate::{log, reasons::*};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpStream, UnixStream},
    time::timeout,
};

pub const WAIT: Duration = Duration::from_secs(30);
pub const HEADER_LIMIT: usize = 16 * 1024;
pub const WRITE_BUFFER: usize = 16 * 1024;

pub struct Request {
    pub method: String,
    pub target: String,
    pub host: String,
    pub port: u16,
    pub wanted: u16,
    pub auth: String,
    pub head: Vec<u8>,
}

pub async fn read_head<R: AsyncRead + Unpin>(reader: &mut BufReader<R>) -> io::Result<Vec<u8>> {
    let mut limited = reader.take(HEADER_LIMIT as u64);
    let mut bytes = Vec::new();
    loop {
        if limited.read_until(b'\n', &mut bytes).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if bytes.ends_with(b"\r\n\r\n") {
            return Ok(bytes);
        }
    }
}

fn authority(s: &str, default: u16) -> (&str, u16) {
    // Rust accepts a leading '+' for unsigned integers. The proxy requires decimal digits only.
    let port = |p: &str| if p.bytes().all(|b| b.is_ascii_digit()) { p.parse().unwrap_or(0) } else { 0 };
    if let Some(ip) = s.strip_prefix('[') {
        let (host, tail) = ip.split_once(']').unwrap_or((ip, ""));
        return (host, tail.strip_prefix(':').map_or(default, port));
    }
    s.rsplit_once(':').map_or((s, default), |(host, p)| (host, port(p)))
}

impl Request {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        // HTTP/1.x bytes are Latin-1. Retain the original bytes of forwarded fields and paths.
        let text: String = bytes.iter().copied().map(char::from).collect();
        let mut lines = text.split("\r\n");
        let mut parts = lines.next()?.split_whitespace();
        let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let (authority_text, path, wanted) = if method.eq_ignore_ascii_case("CONNECT") {
            (target, "", 443)
        } else if target.get(..7)?.eq_ignore_ascii_case("http://") {
            let (a, p) = target[7..].split_once('/').unwrap_or((&target[7..], ""));
            (a, p, 80)
        } else {
            return None;
        };
        let (name, port) = authority(authority_text, wanted);
        let host = crate::policy::normal(name);
        let mut head = String::new();
        if wanted == 80 {
            head = format!("{method} /{path} {version}\r\nHost: {host}\r\n");
        }
        let mut auth = None;
        for line in lines.take_while(|line| !line.is_empty()) {
            if line.contains(['\n', '\r', '\0']) {
                return None;
            }
            let (key, value) = line.split_once(':').unwrap_or((line, ""));
            match key.trim().to_ascii_lowercase().as_str() {
                "proxy-authorization" => {
                    auth.get_or_insert_with(|| value.to_owned());
                }
                "proxy-connection" | "host" => (),
                _ if wanted == 80 => {
                    head.push_str(line);
                    head.push_str("\r\n");
                }
                _ => (),
            }
        }
        if wanted == 80 {
            head.push_str("\r\n");
        }
        Some(Self {
            method: method.into(),
            target: target.into(),
            host,
            port,
            wanted,
            auth: auth.unwrap_or_default(),
            head: head.chars().map(|ch| ch as u8).collect(),
        })
    }

    pub fn log(&self, verdict: &str, agent: Option<&str>) {
        log(verdict, &self.method, &self.target, agent);
    }
}

pub async fn answer(w: &mut (impl AsyncWrite + Unpin), status: u16, reason: &str) {
    let body = body(reason).map(str::to_owned).unwrap_or_else(|| format!("{status} {reason}.")) + "\n";
    let extra = if status == 407 { "Proxy-Authenticate: Basic realm=\"bipagents\"\r\n" } else { "" };
    let msg=format!("HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
    let _ = w.write_all(msg.as_bytes()).await;
}

// ipaddress.is_global excluding multicast/reserved, including the special-use exceptions.
// Only global unicast IPv6. NAT64, 6to4 and private IPv4-mapped addresses must never get out.
pub fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => {
            let [a, b, c, d] = v.octets();
            !(v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (18..=19).contains(&b))
                || (a == 192 && b == 0 && c == 0 && !matches!(d, 9 | 10)))
        }
        IpAddr::V6(v) => {
            let [a, b, c, _, _, _, _, _] = v.segments();
            if a == 0x2001 && b < 0x200 {
                return matches!(v.segments(), [0x2001, 1, 0, 0, 0, 0, 0, 1 | 2])
                    || b == 3
                    || (b == 4 && c == 0x112)
                    || (0x20..0x40).contains(&b);
            }
            (0x2000..0x4000).contains(&a) && a != 0x2002 && !(a == 0x2001 && b == 0xdb8) && !(a == 0x3fff && b < 0x1000)
        }
    }
}

pub struct Checked(Vec<SocketAddr>);
impl Checked {
    pub fn new(addresses: Vec<SocketAddr>) -> Option<Self> {
        (!addresses.is_empty() && addresses.iter().all(|a| public(a.ip()))).then_some(Self(addresses))
    }
    // Connect accepts only the checked numeric results. There is no second lookup.
    pub async fn connect(self) -> io::Result<TcpStream> {
        let mut last = io::ErrorKind::NotFound.into();
        for address in self.0 {
            match timeout(WAIT, TcpStream::connect(address)).await {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(e)) => last = e,
                Err(_) => last = io::ErrorKind::TimedOut.into(),
            }
        }
        Err(last)
    }
}

pub async fn resolve(host: &str, port: u16) -> io::Result<Option<Checked>> {
    if host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok() {
        return Ok(None);
    }
    let found = timeout(WAIT, tokio::net::lookup_host((host, port))).await??;
    Ok(Checked::new(found.collect()))
}

pub fn phone_answer(error: &str) -> (u16, &'static str) {
    match error.replace('-', "_").as_str() {
        "paused" | "off" | "timeout" | "rate" | "expired" | "wifi_only" | "phone" => (503, PHONE_PAUSED),
        "dns" | "connect" => (502, PHONE_FAILED),
        _ => (403, PHONE_REFUSED),
    }
}

pub async fn phone(path: &str, host: &str, agent: &str) -> Result<BufReader<UnixStream>, String> {
    let name: String = agent.chars().filter(|c| c.is_alphanumeric() || "-_.".contains(*c)).take(64).collect();
    let name = if name.is_empty() { "-" } else { &name };
    let exchange = async {
        let mut hub = BufReader::new(UnixStream::connect(path).await?);
        hub.write_all(format!("EXIT {host} 443 {name}\n").as_bytes()).await?;
        let mut line = Vec::new();
        (&mut hub).take(65536).read_until(b'\n', &mut line).await?;
        Ok::<_, io::Error>((hub, line))
    };
    let Ok(Ok((hub, line))) = timeout(WAIT, exchange).await else { return Err("paused".into()) };
    if line.starts_with(b"OK") {
        return Ok(hub);
    }
    let reason = String::from_utf8_lossy(line.get(4..).unwrap_or_default());
    let reason = reason.trim();
    Err(if reason.is_empty() { "paused".into() } else { reason.chars().take(40).collect() })
}
#[cfg(test)]
impl Checked {
    pub fn addresses(&self) -> &[SocketAddr] {
        &self.0
    }
}
