//! Single-threaded opaque CONNECT / absolute HTTP relay. Policy changes and quota reservations
//! are synchronous. Each direction has one bounded buffer, no queue between the reader and writer.
#[allow(dead_code)]
#[rustfmt::skip]
#[path = "../../src/bot_hosts.rs"]
mod bot_hosts;
mod counts;
mod policy;
mod reasons;
#[cfg(test)]
mod tests;
mod wire;

use counts::Counts;
use policy::{Config, Network};
use reasons::*;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::{self, Write},
    rc::Rc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    signal::unix::{signal, SignalKind},
    task::LocalSet,
    time::{sleep, timeout},
};
use wire::*;

const MAX_OPEN_PER_CLIENT: usize = 128;
const MAX_OPEN_TOTAL: usize = 384;

fn log(verdict: &str, method: &str, target: &str, agent: Option<&str>) {
    let who = agent.map(|a| format!(" [{a}]")).unwrap_or_default();
    let target: String = target.chars().take(200).collect();
    let _ =
        writeln!(io::stdout(), "{} {verdict}{who} {method} {target}", chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"));
}

#[derive(Default)]
struct State {
    config: Config,
    counts: Counts,
    open: HashMap<String, usize>,
    #[cfg(test)]
    fixture: tests::Fixture,
}
type Shared = Rc<RefCell<State>>;

struct ClientSlot {
    state: Shared,
    peer: String,
}

impl Drop for ClientSlot {
    fn drop(&mut self) {
        self.state.borrow_mut().release(&self.peer);
    }
}

impl State {
    fn save(&mut self) {
        self.counts.save(&self.config.usage);
    }
    fn usage(&mut self) {
        self.counts.usage(&self.config.usage);
    }

    fn acquire(&mut self, peer: &str) -> bool {
        #[cfg(not(test))]
        let (per, total) = (MAX_OPEN_PER_CLIENT, MAX_OPEN_TOTAL);
        #[cfg(test)]
        let (per, total) = (self.fixture.per, self.fixture.total);
        if self.open.get(peer).copied().unwrap_or(0) >= per || self.open.values().sum::<usize>() >= total {
            return false;
        }
        *self.open.entry(peer.into()).or_default() += 1;
        true
    }

    fn release(&mut self, peer: &str) {
        if let Some(n) = self.open.get_mut(peer) {
            *n -= 1;
            if *n == 0 {
                self.open.remove(peer);
            }
        }
    }

    fn authorize(&mut self, r: &Request, net: Network, agent: Option<&str>, peer: &str) -> Result<Guard, Denial> {
        let c = &mut self.config;
        let connector = c.connector(agent);
        let host = r.host.as_str();
        if !c.allowed(host, r.port, r.wanted, agent, net) {
            if agent.is_none() && r.auth.is_empty() && r.wanted == 443 && r.port == 443 && !net.browser && !net.sandbox
            {
                return Err(("ask-credentials", 407, "Proxy Authentication Required"));
            }
            let reason = if net.strict || connector {
                NOT_CONNECTOR
            } else if agent.is_none() {
                NOT_OPEN
            } else if r.port != 443 || r.wanted != 443 {
                NOT_HTTPS
            } else {
                PRIVATE
            };
            return Err(("blocked", 403, reason));
        }
        let registry = c.registries.contains(host);
        let mut senders = Vec::new();
        if registry {
            if let Some(a) = agent {
                senders.push(a.to_owned());
            }
            senders.push(format!("@{peer}"));
            if let Some(reason) = self.counts.registry(c, &senders, None) {
                let verdict = if reason == REGISTRY_DAY {
                    "blocked (registry sending limit, day)"
                } else {
                    "blocked (registry sending limit, hour)"
                };
                return Err((verdict, 403, reason));
            }
        }
        if let Some(a) = agent {
            if !connector {
                if !registry && c.blocked(host) {
                    return Err(("blocked (blocklist)", 403, BLOCKED));
                }
                let max = c.limit("download_day");
                if max > 0 && self.counts.day(a).received >= max {
                    return Err(("blocked (download limit)", 403, DOWNLOADS));
                }
                if !registry && c.dangerous(host) {
                    return Err(("blocked (danger list)", 403, DANGER));
                }
                if !registry && policy::suspect(host) {
                    return Err(("blocked (encoded name)", 403, SUSPECT_NAME));
                }
            }
            if self.counts.too_many(a, c.limit("connections_minute")) {
                return Err(("blocked (connections per minute)", 429, CONNECTIONS));
            }
        }
        let phone = c.phone(host, agent);
        if phone && r.wanted != 443 {
            return Err(("blocked (phone exit: HTTPS only)", 403, NOT_HTTPS));
        }
        if connector {
            senders.clear();
        }
        Ok(Guard { agent: agent.map(str::to_owned), connector, senders, phone, ..Guard::default() })
    }
}

type Denial = (&'static str, u16, &'static str);

#[derive(Default)]
struct Guard {
    agent: Option<String>,
    connector: bool,
    senders: Vec<String>,
    phone: bool,
    up: Cell<u64>,
    down: Cell<u64>,
}

impl Guard {
    fn sending(&self, s: &mut State, host: &str, size: u64) -> Result<(), &'static str> {
        self.up.set(self.up.get() + size);
        if self.connector {
            return Ok(());
        }
        if !self.senders.is_empty() {
            s.config.refresh();
            if let Some(reason) = s.counts.registry(&s.config, &self.senders, Some(size)) {
                log(
                    &format!("cut (registry: sending limit reached, {} bytes in this tunnel)", self.up.get()),
                    "SEND",
                    host,
                    self.agent.as_deref().or_else(|| self.senders.last().map(String::as_str)),
                );
                s.save();
                return Err(reason);
            }
        }
        if let Some(a) = &self.agent {
            s.counts.day(a).sent += size;
        }
        Ok(())
    }

    fn receiving(&self, s: &mut State, size: u64) -> bool {
        self.down.set(self.down.get() + size);
        if let Some(a) = self.agent.as_deref().filter(|_| !self.connector) {
            s.config.refresh();
            let max = s.config.limit("download_day");
            let day = s.counts.day(a);
            day.received += size;
            if max > 0 && day.received >= max {
                if !day.download_logged {
                    day.download_logged = true;
                    log("download-limit", "DAY", &format!("{} bytes", day.received), Some(a));
                }
                s.save();
                return false;
            }
        }
        true
    }
}

async fn pump(
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
    size: usize,
    draining: &Cell<bool>,
    mut take: impl FnMut(usize) -> bool,
) -> io::Result<()> {
    let mut buffer = vec![0; size];
    loop {
        let n = reader.read(&mut buffer).await?;
        if n == 0 {
            return Ok(());
        }
        if !take(n) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        writer.write_all(&buffer[..n]).await?;
        if draining.get() {
            return Ok(());
        }
    }
}

async fn switched(state: &Shared, host: &str, g: &Guard) {
    if state.borrow().config.exit.is_empty() || g.agent.is_none() {
        return std::future::pending().await;
    }
    loop {
        sleep(Duration::from_secs(1)).await;
        let c = &mut state.borrow_mut().config;
        c.refresh();
        if c.route_changed(host, g.agent.as_deref(), g.phone) {
            log("closed (phone exit switched)", "CONNECT", &format!("{host}:443"), g.agent.as_deref());
            return;
        }
    }
}

async fn tunnel(
    state: &Shared,
    mut client: BufReader<TcpStream>,
    mut site: impl AsyncRead + AsyncWrite + Unpin,
    r: Request,
    g: Guard,
) -> io::Result<()> {
    let agent = g.agent.as_deref();
    r.log(if g.phone { "allowed (phone exit)" } else { "allowed" }, agent);
    if r.head.is_empty() {
        client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?;
    } else {
        let result = g.sending(&mut state.borrow_mut(), &r.host, r.head.len() as u64);
        if let Err(reason) = result {
            answer(&mut client, 403, reason).await;
            return Ok(());
        }
        site.write_all(&r.head).await?;
    }
    let started = Instant::now();
    let (cr, cw) = tokio::io::split(client);
    let (sr, sw) = tokio::io::split(site);
    #[cfg(not(test))]
    let size = WRITE_BUFFER;
    #[cfg(test)]
    let size = state.borrow().fixture.buffer;
    #[cfg(test)]
    let observation = tests::observe(state, &r.host);
    let draining = Cell::new(false);
    let down = pump(sr, cw, size, &draining, |n| {
        #[cfg(test)]
        observation.record(n);
        g.receiving(&mut state.borrow_mut(), n as u64)
    });
    tokio::pin!(down);
    tokio::select! {
        result = pump(cr, sw, size, &draining, |n| g.sending(&mut state.borrow_mut(), &r.host, n as u64).is_ok()) => {
            // On a clean client FIN, finish at most one in-flight reply. Never wait for
            // an idle site or a stalled client indefinitely, or drain after a quota cut.
            if result.is_ok() {
                draining.set(true);
                let _ = timeout(Duration::from_millis(10), down).await;
            }
        },
        _ = &mut down => (),
        _ = switched(state, &r.host, &g) => (),
    }
    if !g.connector {
        r.log(&format!("closed up={} down={} secs={}", g.up.get(), g.down.get(), started.elapsed().as_secs()), agent);
    }
    Ok(())
}

fn error_text(e: &io::Error, fallback: &str) -> String {
    let kind = match e.kind() {
        io::ErrorKind::ConnectionRefused => "ConnectionRefusedError",
        io::ErrorKind::TimedOut => "TimeoutError",
        io::ErrorKind::InvalidInput => "ValueError",
        _ => fallback,
    };
    format!("{kind}: {:.120}", e.to_string())
}

async fn direct(r: &Request, agent: Option<&str>) -> Result<TcpStream, (u16, &'static str)> {
    let addresses = match resolve(&r.host, r.port).await {
        Ok(Some(checked)) => checked,
        Ok(None) => {
            r.log("blocked-address", agent);
            return Err((403, PRIVATE));
        }
        Err(e) => {
            log(&format!("name-not-found ({})", error_text(&e, "gaierror")), "RESOLVE", &r.host, None);
            r.log("failed (name not found)", agent);
            return Err((502, "Bad Gateway (site name not found)"));
        }
    };
    addresses.connect().await.map_err(|e| {
        r.log(&format!("failed ({})", error_text(&e, "OSError")), agent);
        (502, "Bad Gateway (site unreachable)")
    })
}

async fn handle(state: &Shared, stream: TcpStream, peer: &str) -> io::Result<()> {
    let local = stream.local_addr()?.ip().to_string();
    let mut client = BufReader::new(stream);
    let Ok(Ok(head)) = timeout(WAIT, read_head(&mut client)).await else {
        // Drain a pending overlong head before close so the client sees EOF, not a TCP reset.
        let _ = client.get_ref().try_read(&mut [0; HEADER_LIMIT]);
        return Ok(());
    };
    let Some(r) = Request::parse(&head) else {
        answer(&mut client, 400, "Bad Request").await;
        return Ok(());
    };
    drop(head);
    let (net, mut agent) = {
        let c = &mut state.borrow_mut().config;
        c.refresh();
        let net = c.network(&local);
        (net, c.identity(net, peer, &r.auth))
    };
    if net.browser && agent.is_none() {
        log("unknown-browser", &r.method, peer, None);
        answer(&mut client, 403, UNKNOWN_BROWSER).await;
        return Ok(());
    }
    use bot_hosts::Never;
    if let Some(kind) = bot_hosts::never(&r.host).filter(|k| *k == Never::Solver || !net.browser) {
        let (verdict, reason) = match kind {
            Never::Solver => ("blocked (captcha-solving service)", SOLVER),
            Never::Check => ("blocked (bot check)", BOT_CHECK),
        };
        r.log(verdict, agent.as_deref().or(Some(peer)));
        answer(&mut client, 403, reason).await;
        return Ok(());
    }
    if net.sandbox && agent.is_none() {
        let (registry, wait) = {
            let c = &mut state.borrow_mut().config;
            c.ask(peer);
            (c.registries.contains(&r.host), c.wait)
        };
        if !registry {
            let start = Instant::now();
            while agent.is_none() && start.elapsed() < wait {
                sleep(Duration::from_millis(200)).await;
                let c = &mut state.borrow_mut().config;
                c.refresh();
                agent = c.identity(net, peer, "");
            }
            if agent.is_none() {
                log("unknown-sandbox", &r.method, &format!("{peer} {}", r.target), None);
                answer(&mut client, 403, UNKNOWN_SANDBOX).await;
                return Ok(());
            }
        }
    }
    let agent = agent.as_deref();
    let result = state.borrow_mut().authorize(&r, net, agent, peer);
    let g = match result {
        Ok(g) => g,
        Err((verdict, status, reason)) => {
            let sender = format!("@{peer}");
            r.log(verdict, agent.or_else(|| matches!(reason, REGISTRY_DAY | REGISTRY_HOUR).then_some(sender.as_str())));
            answer(&mut client, status, reason).await;
            return Ok(());
        }
    };
    if g.phone {
        let path = state.borrow().config.exit.clone();
        match phone(&path, &r.host, agent.unwrap()).await {
            Ok(hub) => return tunnel(state, client, hub, r, g).await,
            Err(error) => {
                r.log(&format!("blocked (phone exit: {error})"), agent);
                let (code, reason) = phone_answer(&error);
                answer(&mut client, code, reason).await;
                return Ok(());
            }
        }
    }
    #[cfg(test)]
    let site_port = state.borrow().fixture.site;
    #[cfg(test)]
    if let Some(port) = site_port {
        let site = TcpStream::connect(("127.0.0.1", port)).await?;
        return tunnel(state, client, site, r, g).await;
    }
    match direct(&r, agent).await {
        Ok(site) => tunnel(state, client, site, r, g).await?,
        Err((status, reason)) => answer(&mut client, status, reason).await,
    }
    Ok(())
}

async fn run(listener: TcpListener, state: Shared) -> io::Result<()> {
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut save = tokio::time::interval(Duration::from_secs(10));
    let mut usage = tokio::time::interval(Duration::from_secs(60));
    save.tick().await;
    usage.tick().await;
    {
        let c = &mut state.borrow_mut().config;
        c.refresh();
        c.refresh_neighbors();
        let mut names: Vec<_> = c.registries.iter().cloned().collect();
        names.sort();
        println!(
            "agents' proxy on :{}, registries: {}; agents from {}; open, known-bad sites refused",
            listener.local_addr()?.port(),
            names.join(", "),
            if c.path().is_empty() { "nowhere" } else { c.path() }
        );
    }
    loop {
        tokio::select! {
            _ = term.recv() => break,
            _ = interrupt.recv() => break,
            _ = save.tick() => state.borrow_mut().save(),
            _ = usage.tick() => state.borrow_mut().usage(),
            result = listener.accept() => {
                let (mut client, address) = match result {
                    Ok(pair) => pair,
                    Err(e) => {
                        eprintln!("accept: {e}");
                        sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                let peer = address.ip().to_string();
                if !state.borrow_mut().acquire(&peer) {
                    log("blocked (too many connections open)", "-", &peer, None);
                    let _ = timeout(Duration::from_millis(100), answer(&mut client, 429, TOO_MANY_OPEN)).await;
                    continue;
                }
                let slot = ClientSlot { state: state.clone(), peer };
                tokio::task::spawn_local(async move {
                    let _ = handle(&slot.state, client, &slot.peer).await;
                });
            }
        }
    }
    state.borrow_mut().save();
    state.borrow_mut().usage();
    Ok(())
}

fn main() -> io::Result<()> {
    // In the running relay's container (sandbox/ipam.rs): its browser interface, put back, has a new MAC.
    if std::env::args().nth(1).as_deref() == Some("neighbors") {
        let mut config = Config::from_env();
        config.refresh();
        config.refresh_neighbors();
        return Ok(());
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(32).build()?;
    let result = LocalSet::new().block_on(&rt, async {
        let port =
            std::env::var("BIP_PORT").unwrap_or_else(|_| "3128".into()).parse::<u16>().map_err(io::Error::other)?;
        let config = Config::from_env();
        let mut counts = Counts::default();
        counts.load(&config.usage);
        let listener = TcpListener::bind(("0.0.0.0", port)).await?;
        run(listener, Rc::new(RefCell::new(State { config, counts, ..Default::default() }))).await
    });
    rt.shutdown_background();
    result
}
