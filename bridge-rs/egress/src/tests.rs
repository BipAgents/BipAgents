use super::*;
use serde_json::{json, Value};
use std::io::BufRead;
use tempfile::tempdir;
use tokio::io::duplex;

pub struct Fixture {
    pub per: usize,
    pub total: usize,
    pub buffer: usize,
    pub site: Option<u16>,
    active: Vec<(String, Rc<Cell<usize>>)>,
}
impl Default for Fixture {
    fn default() -> Self {
        Self { per: MAX_OPEN_PER_CLIENT, total: MAX_OPEN_TOTAL, buffer: WRITE_BUFFER, site: None, active: vec![] }
    }
}

pub struct Observation(Shared, Rc<Cell<usize>>);
pub fn observe(s: &Shared, host: &str) -> Observation {
    let peak = Rc::new(Cell::new(0));
    s.borrow_mut().fixture.active.push((host.into(), peak.clone()));
    Observation(s.clone(), peak)
}

impl Observation {
    pub fn record(&self, n: usize) {
        self.1.set(self.1.get().max(n));
    }
}

impl Drop for Observation {
    fn drop(&mut self) {
        self.0.borrow_mut().fixture.active.retain(|(_, size)| !Rc::ptr_eq(size, &self.1));
    }
}

// The original pytest suite also inspects and mutates in-process state. This driver is compiled
// only into the Rust test executable. No control socket or DNS override exists in production.
fn mock_neighbors(lines: &mut impl Iterator<Item = String>) {
    // Let pytest's mock socket decide whether each operation succeeded before continuing.
    let lines = RefCell::new(lines);
    let call = |args: Value| {
        println!("SOCKET {args}");
        match lines.borrow_mut().next().as_deref() {
            Some("ok") => Ok(()),
            _ => Err(io::Error::other("mock socket error")),
        }
    };
    let mut config = Config::from_env();
    config.refresh();
    config.announce_with(|addr, option| {
        call(json!(["bind", addr, option]))?;
        Ok(|bytes: &[u8], peer| {
            call(json!(["sendto", bytes, peer]))?;
            Ok(bytes.len())
        })
    });
    println!("RESULT null");
}

#[test]
fn python_driver() {
    if std::env::var_os("EGRESS_FIXTURE").is_none() {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    LocalSet::new().block_on(&rt, async {
        let config = Config::from_env();
        let mut s = State { config, ..Default::default() };
        if let Ok(site) = std::env::var("TEST_SITE_PORT") {
            s.fixture.site = Some(site.parse().unwrap());
            let port = std::env::var("BIP_PORT").unwrap().parse::<u16>().unwrap();
            let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
            run(listener, Rc::new(RefCell::new(s))).await.unwrap();
            return;
        }
        let shared = Rc::new(RefCell::new(s));
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        std::thread::spawn(move || {
            let mut lines = io::stdin().lock().lines().map_while(Result::ok);
            while let Some(line) = lines.next() {
                if line == "NEIGHBORS" {
                    mock_neighbors(&mut lines);
                } else if tx.blocking_send(line).is_err() {
                    break;
                }
            }
        });
        while let Some(line) = rx.recv().await {
            let args: Value = serde_json::from_str(&line).unwrap();
            let op = args[0].as_str().unwrap();
            let arg = args[1].as_str().unwrap_or_default();
            let host = policy::normal(arg);
            let name = args[2].as_str();
            shared.borrow_mut().config.refresh();
            let result = match op {
                "start" => {
                    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                    let port = listener.local_addr().unwrap().port();
                    {
                        let f = &mut shared.borrow_mut().fixture;
                        f.site = args[1].as_u64().map(|n| n as u16);
                        f.per = args[2].as_u64().unwrap() as usize;
                        f.total = args[3].as_u64().unwrap() as usize;
                        f.buffer = args[4].as_u64().unwrap() as usize;
                    }
                    tokio::task::spawn_local(run(listener, shared.clone()));
                    json!(port)
                }
                "resolve" => {
                    assert!(resolve(&host, 443).await.unwrap().is_none());
                    json!([])
                }
                _ => {
                    let s = &mut *shared.borrow_mut();
                    let c = &mut s.config;
                    match op {
                        "who" => json!(c.who(arg)),
                        "limit" => json!(c.limit(arg)),
                        "public" => json!(arg.parse().is_ok_and(public)),
                        "allowed" => json!(c.allowed(
                            &host,
                            args[2].as_u64().unwrap() as u16,
                            args[3].as_u64().unwrap() as u16,
                            args[4].as_str(),
                            Network { strict: args[5] == true, browser: args[6] == true, sandbox: false }
                        )),
                        "blocked_name" => json!(c.blocked(&host)),
                        "danger_name" => json!(c.dangerous(&host)),
                        "suspect_name" => json!(policy::suspect(&host)),
                        "never" => json!(bot_hosts::never(&host).map(|k| format!("{k:?}").to_lowercase())),
                        "phone_exit" => json!(c.phone(&host, name)),
                        "day_of" => json!(s.counts.day(arg)),
                        "sent" => {
                            s.counts.day(arg).sent = args[2].as_u64().unwrap();
                            Value::Null
                        }
                        "save_counts" => {
                            s.save();
                            Value::Null
                        }
                        "write_usage" => {
                            s.usage();
                            Value::Null
                        }
                        "load_counts" => {
                            s.counts.load(&c.usage);
                            Value::Null
                        }
                        "clear_days" => {
                            s.counts.days.clear();
                            Value::Null
                        }
                        "days" => json!(s.counts.days),
                        "registries" => json!(s.counts.registries),
                        "day_limit" => {
                            s.counts.registries.get_mut(arg).unwrap().3 = c.limit("registry_day");
                            Value::Null
                        }
                        "registry_over" => {
                            let senders: Vec<String> = serde_json::from_value(args[1].clone()).unwrap();
                            json!(s.counts.registry(c, &senders, None).map(|v| if v == REGISTRY_HOUR {
                                "hour"
                            } else {
                                "day"
                            }))
                        }
                        "open" => json!(s.open),
                        "active" => json!(s.fixture.active.iter().map(|(h, n)| (h, n.get())).collect::<Vec<_>>()),
                        "route_changed" => json!(c.route_changed(&host, name, args[3] == true)),
                        "constants" => json!([
                            HEADER_LIMIT,
                            MAX_OPEN_PER_CLIENT,
                            MAX_OPEN_TOTAL,
                            WRITE_BUFFER,
                            DANGER,
                            BOT_CHECK,
                            body(BOT_CHECK),
                            c.limit("registry_hour"),
                            c.limit("registry_day")
                        ]),
                        _ => panic!("{op}"),
                    }
                }
            };
            println!("RESULT {result}");
        }
    });
}

const AUTH: &str = "Basic dmllOnQtdmll";
const SITE: &str = "www.lemonde.fr";
fn state() -> State {
    use sha2::{Digest, Sha256};
    let mut s = State::default();
    s.config.registries.extend(["pypi.org".into(), "deb.debian.org".into()]);
    s.config.policy.data = json!({
        "agents":{"vie":{"key":hex::encode(Sha256::digest("t-vie"))},"budget":{},
        "conn":{"key":hex::encode(Sha256::digest("t-conn")),"connector":true,"hosts":["api.garmin.example","*.partner.org"]}},
        "browsers":{"10.233.82.10":"vie"},"sandboxes":{"10.233.80.10":"vie"},"limits":{}
    });
    s
}
fn request(host: &str) -> Request {
    Request::parse(format!("CONNECT {host}:443 HTTP/1.1\r\n\r\n").as_bytes()).unwrap()
}
fn guard(s: &mut State, host: &str) -> Guard {
    s.authorize(&request(host), Network::default(), Some("vie"), "peer").unwrap()
}
#[test]
fn who_checks_the_token() {
    let c = state().config;
    assert_eq!(c.who(AUTH).as_deref(), Some("vie"));
    for auth in ["Basic !!!", "Basic dmllOm5v", "Bearer t-vie", "", "Basic bm9ib2R5OnQtdmll"] {
        assert_eq!(c.who(auth), None);
    }
}
#[test]
fn reading_is_open_to_known_agents_never_this_machine() {
    let c = state().config;
    let net = Network::default();
    for host in [SITE, "xn--bcher-kva.example"] {
        assert!(c.allowed(host, 443, 443, Some("vie"), net));
        assert!(!c.allowed(host, 80, 80, Some("vie"), net));
        assert!(c.allowed(host, 80, 80, Some("vie"), Network { browser: true, ..net }));
        assert!(!c.allowed(host, 8443, 443, Some("vie"), net));
    }
    for host in [
        "localhost",
        "nas.local",
        "host.containers.internal",
        "10.0.0.1",
        "[::1]",
        "router.home",
        "x",
        "foo.test",
        "a.arpa",
    ] {
        assert!(!c.allowed(host, 443, 443, Some("vie"), net), "{host}");
    }
}
#[test]
fn a_connector_reaches_its_hosts_only() {
    let c = state().config;
    let strict = Network { strict: true, ..Default::default() };
    for h in ["api.garmin.example", "a.b.partner.org"] {
        assert!(c.allowed(h, 443, 443, Some("conn"), strict));
        assert!(!c.allowed(h, 80, 80, Some("conn"), strict));
        assert!(!c.allowed(h, 443, 443, Some("vie"), strict));
    }
    for h in ["pypi.org", SITE, "partner.org", "otherpartner.org"] {
        assert!(!c.allowed(h, 443, 443, Some("conn"), strict));
    }
}
#[tokio::test]
async fn never_an_address_of_this_machine() {
    for ip in [
        "127.0.0.1",
        "10.0.0.5",
        "192.168.1.2",
        "172.17.0.1",
        "100.64.0.0",
        "100.127.255.255",
        "169.254.169.254",
        "::1",
        "fd00::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "0.0.0.0",
        "224.1.1.1",
        "240.1.1.1",
        "192.0.2.1",
        "2001:db8::1",
        "3fff::1",
        "ff02::1",
    ] {
        assert!(!public(ip.parse().unwrap()), "{ip}");
    }
    for ip in ["100.63.255.255", "100.128.0.0", "151.101.0.223", "2a04:4e42::223"] {
        assert!(public(ip.parse().unwrap()));
    }
    for h in ["localhost", "127.0.0.1", "8.8.8.8", "[::1]"] {
        assert!(resolve(h, 443).await.unwrap().is_none());
    }
}
#[test]
fn never_an_ipv4_wrapped_in_ipv6() {
    for ip in [
        "64:ff9b::c0a8:101",
        "64:ff9b::a00:1",
        "64:ff9b::7f00:1",
        "64:ff9b::808:808",
        "64:ff9b:1::c0a8:101",
        "2002:c0a8:101::1",
        "2002:a00:1::",
        "2002:808:808::1",
        "::ffff:192.168.1.1",
        "::ffff:10.0.0.1",
    ] {
        assert!(!public(ip.parse().unwrap()), "{ip}");
    }
    for ip in ["::ffff:8.8.8.8", "2001:4860:4860::8888", "2003::1"] {
        assert!(public(ip.parse().unwrap()));
    }
}
#[test]
fn rejects_mixed_dns_and_pins_the_original_answer() {
    let good = "93.184.216.34:443".parse().unwrap();
    let bad = "10.0.0.1:443".parse().unwrap();
    assert!(Checked::new(vec![good, bad]).is_none());
    assert!(Checked::new(vec![]).is_none());
    let mut dns = vec![good];
    let checked = Checked::new(dns.clone()).unwrap();
    dns[0] = bad;
    assert_eq!(checked.addresses(), [good]);
    assert!(Checked::new(dns).is_none());
}
#[test]
fn one_shop_its_tracker_and_its_ordering_platform_pass_with_no_report() {
    let mut s = state();
    for h in [
        "www.terramoka.fr",
        "www.google-analytics.com",
        "terra-moka.mylightspeed.app",
        "order.mylightspeed.app",
        "upload.example.net",
    ] {
        guard(&mut s, h).sending(&mut s, h, 2 << 20).unwrap();
    }
    assert_eq!(s.counts.day("vie").sent, 10 << 20);
    assert!(s.counts.registries.is_empty());
}
#[test]
fn a_known_bad_site_and_a_name_carrying_data_are_refused_with_their_reason() {
    use sha2::{Digest, Sha256};
    let dir = tempdir().unwrap();
    let file = dir.path().join("danger.bin");
    let mut digests: Vec<_> =
        ["scam.example.net", "paypa1-login.example"].map(|n| Sha256::digest(n)[..8].to_vec()).into();
    digests.sort();
    let mut bytes = digests.concat();
    bytes.push(1);
    std::fs::write(&file, bytes).unwrap();
    let mut s = state();
    s.config.set_danger(file);
    let blob = "0123456789abcdef0123456789abcdef0123456789abcdef";
    for (host, reason) in [("www.Paypa1-Login.example.", DANGER), ("a.scam.example.net", DANGER), (blob, SUSPECT_NAME)]
    {
        let r = request(&format!("{host}{}", if host == blob { ".t.evil.example" } else { "" }));
        assert_eq!(s.authorize(&r, Network::default(), Some("vie"), "p").err().unwrap().2, reason);
    }
    let label = &blob[..30];
    assert!(policy::suspect(&format!("{label}.{label}.{label}.example")));
    for host in [
        "d1a2b3c4d5e6f7.cloudfront.net",
        "0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com",
        "my-very-long-but-ordinary-subdomain-name-here.example.com",
        "fonts.gstatic.com",
        "example.net",
    ] {
        guard(&mut s, host);
    }
}
#[test]
fn registries_take_installs_not_uploads() {
    let mut s = state();
    s.config.policy.data["limits"]["registry_hour"] = json!(256);
    let g = s.authorize(&request("pypi.org"), Network::default(), None, "peer").unwrap();
    assert!(g.sending(&mut s, "pypi.org", 257).is_err());
    for a in ["vie", "budget"] {
        assert_eq!(
            s.authorize(&request("pypi.org"), Network::default(), Some(a), "peer").err().unwrap().2,
            REGISTRY_HOUR
        );
    }
    guard(&mut s, SITE);
    s.counts.registries.get_mut("@peer").unwrap().3 = 24 << 20;
    assert_eq!(s.counts.registry(&s.config, &g.senders, None), Some(REGISTRY_DAY));
}
#[test]
fn an_install_stays_far_below_the_registries_ceiling() {
    let mut s = state();
    for _ in 0..40 {
        let g = guard(&mut s, "pypi.org");
        g.sending(&mut s, "pypi.org", 1805 + 50 * 705).unwrap();
        assert!(g.receiving(&mut s, 10000000));
    }
    assert_eq!(s.counts.registries["vie"].1, 40 * (1805 + 50 * 705));
    assert!(s.counts.registries["vie"].1 < s.config.limit("registry_hour") / 4);
}
#[test]
fn plain_http_carries_the_requested_host() {
    let r=Request::parse(b"GET http://Deb.debian.org./debian/dists HTTP/1.1\r\nHost: attacker\r\nHOST: x\r\nProxy-Authorization: secret\r\nproxy-authorization: second\r\nproxy-connection: x\r\nAccept: */*\r\n\r\n").unwrap();
    assert_eq!(r.head, b"GET /debian/dists HTTP/1.1\r\nHost: deb.debian.org\r\nAccept: */*\r\n\r\n");
    assert!(Request::parse(b"GET /relative HTTP/1.1\r\n\r\n").is_none());
}
#[tokio::test]
async fn one_client_cannot_hold_the_proxys_memory() {
    let mut s = state();
    for _ in 0..128 {
        assert!(s.acquire("a"));
    }
    assert!(!s.acquire("a"));
    s.release("a");
    assert!(s.acquire("a"));
    let bytes = vec![b'a'; HEADER_LIMIT + 1];
    assert!(read_head(&mut BufReader::new(&bytes[..])).await.is_err());
}
#[test]
fn ports_use_only_digits_and_colonless_headers_keep_their_filter() {
    for target in ["host.example:+443", "[host.example]:+443"] {
        let r = Request::parse(format!("CONNECT {target} HTTP/1.1\r\nX-Bare\r\n\r\n").as_bytes()).unwrap();
        assert!(!state().config.allowed(&r.host, r.port, r.wanted, Some("vie"), Network::default()));
    }
    let r = Request::parse(
        b"GET http://host.example/ HTTP/1.1\r\nX-Bare\r\nProxy-Authorization\r\nProxy-Connection\r\nHost\r\n\r\n",
    )
    .unwrap();
    assert_eq!(r.head, b"GET / HTTP/1.1\r\nHost: host.example\r\nX-Bare\r\n\r\n");
}

#[test]
fn network_errors_keep_their_class_and_at_most_120_characters() {
    let e = io::Error::other("é".repeat(150));
    assert_eq!(error_text(&e, "gaierror"), format!("gaierror: {}", "é".repeat(120)));
    assert!(error_text(&io::ErrorKind::TimedOut.into(), "gaierror").starts_with("TimeoutError: "));
}

#[test]
fn unwinding_releases_the_client_slot() {
    let shared = Rc::new(RefCell::new(state()));
    assert!(shared.borrow_mut().acquire("peer"));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _slot = ClientSlot { state: shared.clone(), peer: "peer".into() };
        panic!("client task failed");
    }));
    assert!(result.is_err());
    assert!(shared.borrow().open.is_empty());
}

#[tokio::test]
async fn client_fin_preserves_the_pending_reply_and_closes_an_idle_site() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    let relay = listener.accept().await.unwrap().0;
    let (mut site, upstream) = duplex(64);
    let shared = Rc::new(RefCell::new(state()));
    let relay = tunnel(&shared, BufReader::new(relay), upstream, request(SITE), Guard::default());
    let exchange = async {
        let mut reply = Vec::new();
        let mut client = BufReader::new(&mut client);
        read_head(&mut client).await.unwrap();
        client.shutdown().await.unwrap();
        tokio::task::yield_now().await;
        site.write_all(b"SITE:").await.unwrap();
        client.read_to_end(&mut reply).await.unwrap();
        assert_eq!(reply, b"SITE:");
    };
    timeout(Duration::from_secs(1), async {
        let (result, ()) = tokio::join!(relay, exchange);
        result.unwrap();
    })
    .await
    .unwrap();
}
#[test]
fn a_restart_keeps_the_counts() {
    let dir = tempdir().unwrap();
    let mut s = state();
    s.config.usage = dir.path().join("usage.json");
    s.config.policy.data["limits"]["registry_hour"] = json!(10);
    guard(&mut s, "pypi.org").sending(&mut s, "pypi.org", 10).unwrap();
    s.save();
    s.counts = Counts::default();
    s.counts.load(&s.config.usage);
    assert_eq!(s.counts.day("vie").sent, 10);
    assert_eq!(s.counts.day("vie").connections, 1);
    assert_eq!(s.authorize(&request("pypi.org"), Network::default(), None, "peer").err().unwrap().2, REGISTRY_HOUR);
    std::fs::write(dir.path().join("counts.json"), r#"{"v":1,"day":"2000-01-01","days":{"vie":{"sent":100}}}"#)
        .unwrap();
    s.counts = Counts::default();
    s.counts.load(&s.config.usage);
    assert!(s.counts.days.is_empty() && s.counts.registries.is_empty());
}
#[tokio::test]
async fn a_flooding_site_with_a_non_reading_client_stays_bounded() {
    let (mut site, rx) = duplex(1);
    let (tx, _client) = duplex(1);
    let seen = Cell::new(0);
    let draining = Cell::new(false);
    let copy = pump(rx, tx, WRITE_BUFFER, &draining, |n| {
        seen.set(seen.get() + n);
        true
    });
    tokio::select! {
        _=copy=>panic!(),
        _=site.write_all(&[0;100])=>panic!(),
        _=sleep(Duration::from_millis(30))=>assert!((1..=2).contains(&seen.get())),
    }
}
#[test]
fn a_total_cap_on_open_connections() {
    let mut s = state();
    for i in 0..384 {
        assert!(s.acquire(&(i % 4).to_string()));
    }
    assert!(!s.acquire("new"));
    for i in 0..384 {
        s.release(&(i % 4).to_string());
    }
    assert!(s.open.is_empty());
}
#[test]
fn counts_are_written_only_when_they_moved_and_saved_with_a_tunnel() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempdir().unwrap();
    let mut s = state();
    s.config.usage = dir.path().join("usage.json");
    let g = guard(&mut s, SITE);
    g.sending(&mut s, SITE, 100).unwrap();
    s.save();
    let path = dir.path().join("counts.json");
    let first = path.metadata().unwrap();
    assert_eq!(first.mode() & 0o777, 0o600);
    s.save();
    assert_eq!(first.ino(), path.metadata().unwrap().ino());
    g.sending(&mut s, SITE, 100).unwrap();
    s.save();
    assert_ne!(first.ino(), path.metadata().unwrap().ino());
}
#[test]
fn downloads_of_any_size_pass() {
    let mut s = state();
    let dir = tempdir().unwrap();
    s.config.usage = dir.path().join("usage.json");
    let g = guard(&mut s, SITE);
    assert!(g.receiving(&mut s, 20 << 20));
    s.usage();
    let data: Value = serde_json::from_slice(&std::fs::read(&s.config.usage).unwrap()).unwrap();
    assert_eq!(data["agents"]["vie"]["received"], 20 << 20);
}
#[test]
fn the_browser_is_known_by_its_address() {
    let mut c = state().config;
    c.browsers.insert("10.233.82.2".into());
    let net = c.network("10.233.82.2");
    assert_eq!(c.identity(net, "10.233.82.10", "").as_deref(), Some("vie"));
    assert_eq!(c.identity(net, "unknown", AUTH), None);
}
#[test]
fn offer_limits_downloads_connections_blocklist() {
    let mut s = state();
    let dir = tempdir().unwrap();
    let path = dir.path().join("block");
    std::fs::write(&path, " # names\nBlocked.Example. # comment\n").unwrap();
    s.config.set_block(path);
    s.config.policy.data["limits"] = json!({"connections_minute":2,"download_day":10});
    assert_eq!(
        s.authorize(&request("x.blocked.example"), Network::default(), Some("vie"), "a").err().unwrap().2,
        BLOCKED
    );
    let g = guard(&mut s, SITE);
    guard(&mut s, SITE);
    assert_eq!(s.authorize(&request(SITE), Network::default(), Some("vie"), "a").err().unwrap().1, 429);
    assert!(g.receiving(&mut s, 9));
    assert!(!g.receiving(&mut s, 1));
    assert_eq!(s.authorize(&request("pypi.org"), Network::default(), Some("vie"), "a").err().unwrap().2, DOWNLOADS);
}
#[test]
fn without_limits_nothing_is_capped_but_sends() {
    let c = state().config;
    assert_eq!(c.limit("download_day"), 0);
    assert_eq!(c.limit("connections_minute"), 0);
    assert_eq!(c.limit("registry_hour"), 6 << 20);
    assert_eq!(c.limit("registry_day"), 24 << 20);
}
#[test]
fn registries_and_anonymous_clients() {
    let mut s = state();
    assert_eq!(s.authorize(&request(SITE), Network::default(), None, "a").err().unwrap().1, 407);
    assert!(s.authorize(&request("pypi.org"), Network::default(), None, "a").is_ok());
    assert!(s.config.allowed("deb.debian.org", 80, 80, None, Network::default()));
}
#[test]
fn a_sandbox_is_known_by_its_address_never_by_credentials() {
    let mut c = state().config;
    c.sandboxes.insert("10.233.80.2".into());
    let net = c.network("10.233.80.2");
    assert_eq!(c.identity(net, "10.233.80.10", "Basic Y29ubjp0LWNvbm4=").as_deref(), Some("vie"));
    assert_eq!(c.identity(net, "unknown", AUTH), None);
}
#[test]
fn an_unknown_sandbox_gets_the_registries_only_and_the_bridge_is_asked() {
    let mut c = state().config;
    let dir = tempdir().unwrap();
    c.reports = dir.path().join("reports").to_string_lossy().into();
    c.ask("peer");
    c.ask("peer");
    let line = std::fs::read_to_string(&c.reports).unwrap();
    assert_eq!(line.lines().count(), 1);
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["address"], "peer");
}
#[test]
fn an_agents_token_is_honoured_nowhere_once_sandboxes_are_known_by_address() {
    let mut c = state().config;
    c.sandboxes.insert("a".into());
    c.strict.insert("b".into());
    for net in ["a", "b", "c"] {
        assert_eq!(c.identity(c.network(net), "unknown", AUTH), None);
    }
    let token = "Basic Y29ubjp0LWNvbm4=";
    assert_eq!(c.identity(c.network("b"), "p", token).as_deref(), Some("conn"));
    assert_eq!(c.identity(c.network("c"), "p", token), None);
}
#[test]
fn bot_checks_and_captcha_services_are_never_reached_by_programs() {
    assert_eq!(bot_hosts::never("api.hcaptcha.com"), Some(bot_hosts::Never::Check));
    assert_eq!(bot_hosts::never("api.2captcha.com"), Some(bot_hosts::Never::Solver));
    assert_eq!(bot_hosts::never(SITE), None);
    assert!(body(BOT_CHECK).unwrap().contains("« Prendre la main »"));
}
#[tokio::test]
async fn phone_exit_hosts_go_to_the_hub_never_direct() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("hub");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let mut c = state().config;
    c.exit = path.to_string_lossy().into();
    c.policy.data["agents"]["vie"]["phone"] = json!([{"site":"ameli.fr","minimal":true}]);
    assert!(c.phone("www.ameli.fr", Some("vie")));
    assert!(!c.phone("x.img.ameli.fr", Some("vie")));
    assert!(!c.phone("evil-ameli.fr", Some("vie")));
    assert!(!c.phone("ameli.fr", Some("budget")));
    let hub = tokio::spawn(async move {
        use tokio::io::AsyncBufReadExt;
        let mut stream = BufReader::new(listener.accept().await.unwrap().0);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        assert_eq!(line, "EXIT www.ameli.fr 443 vie\n");
        stream.write_all(b"OK\nhello").await.unwrap();
    });
    let mut stream = phone(&c.exit, "www.ameli.fr", "vie").await.unwrap();
    let mut data = [0; 5];
    stream.read_exact(&mut data).await.unwrap();
    assert_eq!(&data, b"hello");
    hub.await.unwrap();
    assert_eq!(phone(&c.exit, "www.ameli.fr", "vie").await.unwrap_err(), "paused");
    assert_eq!(phone_answer("dns").0, 502);
    assert_eq!(phone_answer("wifi-only").0, 503);
    assert_eq!(phone_answer("private").0, 403);
}
#[tokio::test]
async fn a_site_switched_to_the_phone_closes_its_direct_tunnels() {
    let mut s = state();
    s.config.exit = "hub".into();
    let g = guard(&mut s, "www.ameli.fr");
    s.config.policy.data["agents"]["vie"]["phone"] = json!([{"site":"ameli.fr"}]);
    let shared = Rc::new(RefCell::new(s));
    timeout(Duration::from_secs(2), switched(&shared, "www.ameli.fr", &g)).await.unwrap();
    let phone = guard(&mut shared.borrow_mut(), "www.ameli.fr");
    assert!(phone.phone);
    shared.borrow_mut().config.policy.data["agents"]["vie"]["phone"] = json!([]);
    timeout(Duration::from_secs(2), switched(&shared, "www.ameli.fr", &phone)).await.unwrap();
}
#[test]
fn replacement_announces_itself_only_to_local_browsers() {
    let mut c = state().config;
    c.policy.data["browsers"] = json!({"10.233.82.10":"vie","10.233.82.250":"vie","10.233.81.10":"vie",
        "10.233.82.255":"vie","10.233.82.1":"vie","127.0.0.1":"vie","example.org":"vie","::1":"vie"});
    let mut peers: Vec<_> = c.neighbors("10.233.82.2".parse().unwrap()).map(|p| p.to_string()).collect();
    peers.sort();
    assert_eq!(peers, ["10.233.82.10", "10.233.82.250"]);
}

// End-to-end streams, including bytes already read with the CONNECT head.
async fn exchange(raw: &[u8], expected: &[u8], browser: bool) {
    let site = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut s = state();
    s.fixture.site = Some(site.local_addr().unwrap().port());
    if browser {
        s.config.browsers.insert("127.0.0.1".into());
        s.config.policy.data["browsers"]["127.0.0.1"] = json!("vie");
    }
    let shared = Rc::new(RefCell::new(s));
    let client = async {
        let mut c = TcpStream::connect(relay.local_addr().unwrap()).await.unwrap();
        c.write_all(raw).await.unwrap();
        let mut reply = Vec::new();
        c.read_to_end(&mut reply).await.unwrap();
        let prefix = if browser { "" } else { "HTTP/1.1 200 Connection established\r\n\r\n" };
        assert_eq!(reply, format!("{prefix}reply").as_bytes());
    };
    let server = async {
        let mut stream = site.accept().await.unwrap().0;
        let mut data = vec![0; expected.len()];
        stream.read_exact(&mut data).await.unwrap();
        assert_eq!(data, expected);
        stream.write_all(b"reply").await.unwrap();
    };
    let proxy = async { handle(&shared, relay.accept().await.unwrap().0, "127.0.0.1").await.unwrap() };
    timeout(Duration::from_secs(5), async {
        tokio::join!(client, proxy, server);
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn opaque_connect_keeps_the_first_frame() {
    exchange(
        b"CONNECT host.example:443 HTTP/1.1\r\nProxy-Authorization: Basic dmllOnQtdmll\r\n\r\n\x16\x03\x01\x00\x01\xff",
        b"\x16\x03\x01\x00\x01\xff",
        false,
    )
    .await;
}
#[tokio::test]
async fn absolute_http_browser_rewrites_host_and_strips_proxy_credentials() {
    exchange(b"POST http://host.example/path?q HTTP/1.1\r\nProxy-Authorization: secret\r\nHost: evil.example\r\nContent-Length: 3\r\n\r\nabc",
        b"POST /path?q HTTP/1.1\r\nHost: host.example\r\nContent-Length: 3\r\n\r\nabc",true).await;
}
#[test]
fn sigterm_with_a_tunnel_open_saves_and_stops() {
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        process::{Command, Stdio},
    };
    let dir = tempdir().unwrap();
    let hold = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let usage = dir.path().join("usage.json");
    let policy = dir.path().join("sites.json");
    std::fs::write(&policy, state().config.policy.data.to_string()).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::python_driver", "--nocapture"])
        .env_clear()
        .env("EGRESS_FIXTURE", "1")
        .env("BIP_POLICY", policy)
        .env("BIP_USAGE", usage)
        .env("TEST_SITE_PORT", hold.local_addr().unwrap().port().to_string())
        .env("BIP_PORT", addr.port().to_string())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(lines.any(|l| l.unwrap().contains("agents' proxy on")));
    let mut client = TcpStream::connect(addr).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(client, "CONNECT host.example:443 HTTP/1.1\r\nProxy-Authorization: {AUTH}\r\n\r\ndata").unwrap();
    let mut upstream = hold.accept().unwrap().0;
    let mut data = [0; 4];
    upstream.read_exact(&mut data).unwrap();
    assert_eq!(&data, b"data");
    // SAFETY: this is the child we just spawned and have not yet waited for.
    assert_eq!(unsafe { libc::kill(child.id() as _, libc::SIGTERM) }, 0);
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(3) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("did not stop");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let counts: Value = serde_json::from_slice(&std::fs::read(dir.path().join("counts.json")).unwrap()).unwrap();
    assert_eq!(counts["days"]["vie"]["sent"], 4);
}
