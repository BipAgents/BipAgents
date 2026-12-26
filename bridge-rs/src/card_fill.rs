//! A payment card typed into the agent's visible browser (browsers.rs), by the bridge, over Chrome's DevTools
//! protocol: the card's numbers go from the bridge's vault to the page's fields and nowhere else (not the agent, not
//! its Hermes, not a log).
//!
//! The page is the agent's current tab: its address is Chrome's own (the main frame's URL in the frame tree, which a
//! page cannot fake), the one the card's allowed sites are checked against and the person is shown. Its fields are
//! found in every frame, payment providers' cross-origin frames included: each frame (and each out-of-process frame,
//! reached through `Target.setAutoAttach`) gets an isolated world of its own where `assets/card_fill.js` looks for
//! the card's fields (autocomplete tokens first, then names, labels and placeholders). Each field is focused and the
//! text typed (`Input.insertText`, as a person typing: the providers' own formatting runs), else set the way a
//! framework sees it; a select (the expiry's month and year) gets its option. Nothing is clicked: the agent presses
//! « Pay » itself once the card is in.
//!
//! Nothing of the agent's runs in the page the card is typed into (security audit 2026-11-11, BV-1): its scripts only
//! read, proven by V8 (browser_mcp.rs `read_only`), and under the payment's hold every other tab is closed (Chrome's own
//! UI aside, `tab_targets`). A page where it typed code (card_pay.rs `code_typed`) is loaded again first (`fresh`). The
//! fields are looked for only in the page's own frames or a known payment provider's frame embedded in it (`Frames`, `PROVIDERS`; strict
//! since card-guards, 14/11: never another site's frame, a provider's frame inside one included). The page itself may be a provider's own payment page
//! (CAWL, PayZen, Monetico…) when this tab came there from the card's site through the pages' own links and forms
//! (`reached_from`). After the payment the tab is left on an empty page (`blank`) unless the page moved on to a new
//! document by itself.

use std::collections::VecDeque;
use std::sync::LazyLock;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};

const SCRIPT: &str = include_str!("../assets/card_fill.js");
const WORLD: &str = "bipagents-card";
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long out-of-process frames take to be reported once auto-attach is on.
const ATTACH_WAIT: Duration = Duration::from_millis(300);
const MAX_SESSIONS: usize = 30;
/// What the relay looks for while a payment holds the browser.
pub const HOLD_HEADER: &str = "x-bip-card";
/// How often a page being reloaded or left is looked at.
const POLL: Duration = Duration::from_millis(200);
/// How long `Page::fresh_tab` waits for the other tabs to close.
const FRESH_TAB_CLOSE: Duration = Duration::from_secs(10);
/// A tab still open after this long is a page that can't run its « leave » (a script that never yields): its script
/// stopped (`Runtime.terminateExecution`) and its renderer too (`Page.crash`), then the tab closed.
const FRESH_TAB_STOP: Duration = Duration::from_secs(4);
/// Marks the element it is called on (in the card script's world: the iframe holding the card's fields) as part of
/// the card's form, for `findButton`.
const ANCHOR: &str = "function () { globalThis.__bipPay.anchor(this); return true; }";

/// A payment provider whose card form the vault may fill (card-guards, 14/11: Alex's test on pharmaciedesdrakkars.com,
/// whose « Carte bancaire » goes to CAWL's payment page, Crédit Agricole × Worldline): `frames`, the hosts of its
/// fields embedded in a shop's page (hosted fields, in a cross-origin frame); `pages`, the hosts of its own payment
/// page a shop sends the tab to (a redirect, or a form posted there). Host suffixes: « adyen.com » covers
/// checkoutshopper-live.adyen.com.
#[derive(Debug)]
pub struct Provider {
    pub name: &'static str,
    pub frames: &'static [&'static str],
    pub pages: &'static [&'static str],
}

/// The providers a card may be typed into, and nowhere else outside the shop's own pages: a frame of another site
/// that is not one of these is never typed into, nor a page of one of these that the tab did not reach from the
/// card's site (`reached_from`). A page whose card form is elsewhere ends as a hand-over (card_pay.rs).
pub const PROVIDERS: &[Provider] = &[
    Provider { name: "Stripe", frames: &["js.stripe.com"], pages: &["checkout.stripe.com", "buy.stripe.com"] },
    Provider { name: "Adyen", frames: &["adyen.com"], pages: &["checkoutshopper-live.adyen.com",
        "checkoutshopper-live-us.adyen.com", "checkoutshopper-live-au.adyen.com", "checkoutshopper-live-apse.adyen.com",
        "checkoutshopper-live-in.adyen.com", "checkoutshopper-test.adyen.com"] },
    Provider { name: "Checkout.com", frames: &["checkout.com"], pages: &["pay.checkout.com", "pay.sandbox.checkout.com"] },
    Provider { name: "Mollie", frames: &["mollie.com"], pages: &["www.mollie.com", "pay.mollie.com"] },
    Provider { name: "PayPlug", frames: &["payplug.com"], pages: &["secure.payplug.com"] },
    Provider { name: "Braintree", frames: &["braintreegateway.com"], pages: &[] },
    Provider { name: "PayPal", frames: &["www.paypal.com"], pages: &[] },
    Provider { name: "Square", frames: &["squarecdn.com", "squareup.com"], pages: &[] },
    Provider { name: "Shopify", frames: &["pci.shopifyinc.com"], pages: &[] },
    // Lyra's brands: PayZen, Systempay (Caisse d'Épargne, Banque Populaire), Sogecommerce, Scellius, Clic&Pay
    Provider { name: "PayZen", frames: &["lyra.com", "payzen.eu"], pages: &["secure.payzen.eu", "secure.lyra.com"] },
    Provider { name: "Systempay", frames: &["systempay.fr"], pages: &["paiement.systempay.fr"] },
    Provider { name: "Sogecommerce", frames: &["sogecommerce.societegenerale.eu"],
               pages: &["sogecommerce.societegenerale.eu"] },
    Provider { name: "Scellius", frames: &["scelliuspaiement.labanquepostale.fr"],
               pages: &["scelliuspaiement.labanquepostale.fr"] },
    Provider { name: "Clic&Pay", frames: &["clicandpay.groupecdn.fr"], pages: &["clicandpay.groupecdn.fr"] },
    // Crédit Agricole: CAWL (with Worldline, on its Direct platform: payment.cawl-solutions.fr is
    // default.ogone.giservices.io, as payment.direct.worldline-solutions.com), and Up2Pay e-Transactions (Paybox)
    Provider { name: "CAWL", frames: &["cawl-solutions.fr"], pages: &["cawl-solutions.fr"] },
    Provider { name: "Up2Pay e-Transactions", frames: &["e-transactions.fr", "paybox.com"],
               pages: &["e-transactions.fr", "paybox.com"] },
    // Worldline: Direct / Online Payments (Ogone's successor, Ingenico ePayments), and Sips (Mercanet, Sogenactif)
    Provider { name: "Worldline", frames: &["worldline-solutions.com", "ogone.com", "secured-by-ingenico.com"],
               pages: &["direct.worldline-solutions.com", "secure.ogone.com", "secured-by-ingenico.com",
                        "sips-services.com", "mercanet.bnpparibas.net", "sogenactif.com"] },
    // Crédit Mutuel / CIC
    Provider { name: "Monetico", frames: &["monetico-services.com"], pages: &["monetico-services.com"] },
    Provider { name: "Axepta", frames: &["axepta.bnpparibas"], pages: &["axepta.bnpparibas"] },
    Provider { name: "Payline", frames: &["payline.com"], pages: &["payline.com"] },
    Provider { name: "HiPay", frames: &["hipay.com"], pages: &["hipay.com"] },
    Provider { name: "Stancer", frames: &["stancer.com"], pages: &["stancer.com"] },
    // merchants have pages of their own under recurly.com and chargebee.com: only the hosts of the fields' frames
    Provider { name: "Recurly", frames: &["api.recurly.com", "js.recurly.com"], pages: &[] },
    Provider { name: "Chargebee", frames: &["js.chargebee.com"], pages: &[] },
];

/// The provider whose fields a frame on `host` holds.
pub fn provider_frame(host: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.frames.iter().any(|f| at_or_below(host, f)))
}

/// The provider whose own payment page `host` is.
pub fn provider_page(host: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.pages.iter().any(|f| at_or_below(host, f)))
}

/// Every provider host (frames and pages), for the browser proxy's guard (browser_mcp.rs: a frame of one of them is
/// a card form; a script never sends the tab to one).
pub fn provider_hosts() -> Vec<&'static str> {
    let mut hosts: Vec<&'static str> = PROVIDERS.iter().flat_map(|p| p.frames.iter().chain(p.pages)).copied().collect();
    hosts.sort_unstable();
    hosts.dedup();
    hosts
}

/// `[vault] test_payment_providers` (bridge.toml, the black-box tests' fake providers): loopback names only
/// (`localhost`, `*.localhost`), so no setting ever adds a real site to `PROVIDERS`.
pub fn test_providers(config: &crate::config::Config) -> Vec<String> {
    config.test_payment_providers.iter().filter(|h| is_loopback_name(h)).cloned().collect()
}

/// `localhost` or a name under it: the browser's own machine, never a site of the web.
pub fn is_loopback_name(host: &str) -> bool {
    host == "localhost" || host.ends_with(".localhost")
}

/// Which frames' fields a card may be typed into (strict, card-guards 14/11): the page's own (its main frame, and frames
/// of its own site: its host or below it, `www.` aside), and a known payment provider's (`PROVIDERS`' `frames`, or a
/// test provider) — each one only when every frame above it is one of these too (`pick`: a provider's frame inside an
/// ad's frame is not the shop's). Never another frame, a frame of another of the card's sites included. Only https
/// frames (or a test page on this machine), never one without a web address (about:blank, data:, blob:).
#[derive(Debug, Clone, PartialEq)]
pub struct Frames {
    top: String,
    test: Vec<String>,
}

fn at_or_below(host: &str, site: &str) -> bool {
    !site.is_empty() && (host == site || host.ends_with(&format!(".{site}")))
}

impl Frames {
    /// The rule for the page at `top_url`.
    pub fn new(top_url: &str) -> Frames {
        let top = origin_of(top_url).map(|(_, host)| host).unwrap_or_default();
        Frames { top, test: Vec::new() }
    }

    /// With the test providers of `config` (`test_providers`).
    pub fn with_tests(mut self, config: &crate::config::Config) -> Frames {
        self.test = test_providers(config);
        self
    }

    pub fn allows(&self, frame_url: &str) -> bool {
        let Some((scheme, host)) = origin_of(frame_url) else { return false };
        if !secure(&scheme, &host) {
            return false;
        }
        let own = self.top.strip_prefix("www.").unwrap_or(&self.top);
        at_or_below(&host, own) || provider_frame(&host).is_some() || self.test.iter().any(|t| at_or_below(&host, t))
    }

    /// A field's frame and every frame above it (`Field::ancestors`) allowed.
    pub fn allows_field(&self, field: &Field) -> bool {
        self.allows(&field.frame_url) && field.ancestors.iter().all(|a| self.allows(a))
    }
}

/// One field of each kind, from the frames `rule` allows (all of them when None): the first found, the page's own
/// before a frame's.
pub fn pick(found: &[Field], rule: Option<&Frames>) -> Vec<Field> {
    let mut out: Vec<Field> = Vec::new();
    for field in found.iter().filter(|f| rule.is_none_or(|r| r.allows_field(f))) {
        if !out.iter().any(|f| f.kind == field.kind) {
            out.push(field.clone());
        }
    }
    out
}

/// What a frame above a field is when the page doesn't say (its parent not reported): never allowed.
pub const UNKNOWN_FRAME: &str = "unknown:";

/// One entry of a tab's history (`Page.getNavigationHistory`): its address and how it was reached (`transitionType`:
/// « link », « form_submit », « typed »…).
#[derive(Debug, Clone, PartialEq)]
pub struct Visit {
    pub url: String,
    pub transition: String,
}

/// A provider's payment page (`entries[current]`, its host one of `PROVIDERS`' `pages`, or a test provider) reached
/// from the card's site in this same tab: the entries before it on that page's own origin, back to the first one, were
/// each reached by the pages themselves (a link, a form sent, a script of the page: « link », « form_submit »), never
/// by an address the browser was sent to (« typed »: the agent's navigate, an address bar, a bookmark), nor reloaded;
/// and the entry right before them is an https page of one of the card's sites (any site for a card without sites).
/// That site's host, or None. A script of the agent's that sends the tab there from the shop's page looks like the
/// shop's own: browser_mcp.rs refuses a script that names a provider's host.
pub fn reached_from(entries: &[Visit], current: usize, sites: &[String], test: &[String]) -> Option<String> {
    let here = entries.get(current)?;
    let (scheme, host) = origin_of(&here.url)?;
    let tested = test.iter().any(|t| at_or_below(&host, t));
    if !secure(&scheme, &host) || (provider_page(&host).is_none() && !tested) {
        return None;
    }
    let origin = url::Url::parse(&here.url).ok()?.origin();
    let mut first = current;
    loop {
        let entry = &entries[first];
        if !matches!(entry.transition.as_str(), "link" | "form_submit") {
            return None;
        }
        if first == 0 {
            return None; // nothing before the provider's page in this tab
        }
        let before = &entries[first - 1];
        let same = url::Url::parse(&before.url).ok().is_some_and(|u| u.origin() == origin);
        if !same {
            let (scheme, shop) = origin_of(&before.url)?;
            return (secure(&scheme, &shop) && crate::cards::site_allowed(sites, &shop) && provider_page(&shop).is_none())
                .then_some(shop);
        }
        first -= 1;
    }
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
type WsMessage = tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum FillError {
    /// Nothing answers on its DevTools port (stopped, or the person holds the browser in the app).
    #[error("the browser cannot be reached")]
    Unreachable,
    /// No web page open.
    #[error("no web page is open")]
    NoPage,
    #[error("browser protocol: {0}")]
    Protocol(String),
    /// The payment was stopped meanwhile (cancel_payment, payments suspended): nothing more was typed.
    #[error("the payment was stopped")]
    Stopped,
    /// A card field would not keep the keyboard's focus (a dialog or a widget of the page took it): nothing was typed
    /// into it, nor anywhere else.
    #[error("a card field would not take the keyboard's focus")]
    Focus,
}

/// Whether the payment typing the card still holds the browser (card_pay.rs): looked at before each step.
pub type Still<'a> = &'a (dyn Fn() -> bool + Sync);

/// A field the card was typed into: its frame and its node (Chrome's backend node id, the same for every DevTools
/// connection while its document lives; 0 when Chrome did not say), to empty exactly it afterwards (`clear`).
#[derive(Debug, Clone, PartialEq)]
pub struct Typed {
    pub frame: String,
    pub node: i64,
}

/// Empties the field it is called on, the way a framework sees it; a select goes back to its first option.
const EMPTY_FIELD: &str = "function () { if (this.tagName === 'SELECT') { this.selectedIndex = 0; } else { \
const proto = this instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype; \
Object.getOwnPropertyDescriptor(proto, 'value').set.call(this, ''); } \
this.dispatchEvent(new Event('input', {bubbles: true})); this.dispatchEvent(new Event('change', {bubbles: true})); \
return true; }";

fn protocol(text: impl Into<String>) -> FillError {
    FillError::Protocol(text.into())
}

/// The card form's pay button `Page::find_pay` found (its world remembers it), to be pressed by `Page::press`.
#[derive(Debug, Clone)]
pub struct PayButton {
    /// Its text (120 characters at most), as the card script read it: lower case, spaces collapsed.
    pub text: String,
    /// The texts of the other controls of its form that would send it too (« Valider » beside « Payer 1 250,00 € »).
    pub others: Vec<String>,
    session: String,
    context: i64,
}

/// One field found: its frame's world, its index there, its kind (number, exp, exp_month, exp_year, csc, name,
/// given_name, family_name, postal) and how the expiry is written (`MM/YY`, `MM/YYYY`, `MMYY`; `YY`, `YYYY`).
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub session: String,
    pub context: i64,
    /// Its frame's id (the same for every DevTools connection).
    pub frame: String,
    pub frame_url: String,
    pub index: u64,
    pub kind: String,
    pub tag: String,
    pub fmt: String,
    pub empty: bool,
    /// The addresses of the frames above its frame, nearest first (none for the page's main frame); `UNKNOWN_FRAME`
    /// for one the page did not report.
    pub ancestors: Vec<String>,
}

/// What to type. Not `Debug`: never printed; wiped from memory when dropped (the security code, given by the person
/// for this payment only, included).
#[derive(zeroize::Zeroize, zeroize::ZeroizeOnDrop)]
pub struct CardValues {
    pub number: String,
    pub exp_month: u32,
    pub exp_year: u32,
    pub csc: String,
    pub name: String,
    pub postal_code: String,
}

impl CardValues {
    /// The text for a field, None when the card has nothing for it.
    fn text_for(&self, field: &Field) -> Option<String> {
        let (mm, yyyy, yy) =
            (format!("{:02}", self.exp_month), self.exp_year.to_string(), format!("{:02}", self.exp_year % 100));
        let (given, family) = match self.name.trim().split_once(' ') {
            Some((g, f)) => (g.to_string(), f.trim().to_string()),
            None => (self.name.trim().to_string(), String::new()),
        };
        let text = match field.kind.as_str() {
            "number" => self.number.clone(),
            "exp" => match field.fmt.as_str() {
                "MM/YYYY" => format!("{mm}/{yyyy}"),
                "MMYY" => format!("{mm}{yy}"),
                _ => format!("{mm}/{yy}"),
            },
            "exp_month" => mm,
            "exp_year" => {
                if field.fmt == "YY" {
                    yy
                } else {
                    yyyy
                }
            }
            "csc" => self.csc.clone(),
            "name" => self.name.trim().to_string(),
            "given_name" => given,
            "family_name" => family,
            "postal" => self.postal_code.trim().to_string(),
            _ => String::new(),
        };
        (!text.is_empty()).then_some(text)
    }
}

/// A DevTools connection to the agent's browser (the browser endpoint, sessions flattened).
pub struct Cdp {
    ws: Box<Ws>,
    next: u64,
    events: VecDeque<Value>,
    // A trusted click can destroy its context before mouseReleased returns.
    click_receipt: Option<(String, i64, String)>,
    // Pending isolated evaluation holding the parent during an iframe click.
    parent_hold: Option<(u64, std::time::Instant)>,
    // Optional on the short-lived navigation connection only. Never retain headers, URLs or bodies.
    requests: Option<Box<Loading>>,

    /// While the bridge reloads or leaves the payment page: a page's « leave this page? » is answered yes (a person
    /// who reloads would answer it too), so it can't hold the reload or the blank page up.
    leave: bool,
}

#[derive(Default)]
struct Loading {
    /// Active requests: `(started_at, is_document)`. Document navigations are never aged out early.
    pending: std::collections::HashMap<String, (std::time::Instant, bool)>,
    last: Option<std::time::Instant>,
    /// The page's own frame and its site, None when Chrome didn't say.
    main: Option<(String, Option<String>)>,
}

impl Loading {
    /// How a request that starts is waited for: Some(true) the page's own document, until it ends; Some(false) its
    /// data or a frame of its own site, for a moment; None not at all. The end of another site's frame is told in that
    /// frame's own session, never here: waited for, it held every page with a map or a booking widget for five seconds.
    fn waits_for(&mut self, params: &Value) -> Option<bool> {
        let kind = params["type"].as_str()?;
        if kind != "Document" {
            return matches!(kind, "XHR" | "Fetch").then_some(false);
        }
        let Some((frame, site)) = self.main.as_mut() else { return Some(true) };
        let asked = frame_site(params["request"]["url"].as_str().unwrap_or(""));
        if params["frameId"].as_str() == Some(frame.as_str()) {
            *site = asked;
            return Some(true);
        }
        (asked.is_some() && asked == *site).then_some(false)
    }
}

/// A page's site as Chrome separates them: its scheme and its registrable domain.
fn frame_site(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    Some(format!("{}://{}", url.scheme(), crate::contact_sites::site_of(url.host_str()?)))
}

/// How long the page's agreement to a click or key in one of its frames is worth. The frame checks it after two or three
/// messages: 50 ms as a rule, up to 450 ms on a core taken by other programs (22/12, 5 good clicks of 20 refused at 350).
pub(crate) const PARENT_AGREES_MS: u64 = 1350;
/// How long the page then stays in our own task, unable to change, unless the frame is done first: always longer than
/// its agreement is worth, so a late click is refused, never made on a page that moved.
pub(crate) const PARENT_HOLD_MS: u64 = PARENT_AGREES_MS + 150;

impl Cdp {
    pub(crate) async fn watch_loading(&mut self, session: &str) {
        if self.requests.is_none()
            && self.call("Network.enable", json!({"maxPostDataSize": 0}), Some(session)).await.is_ok()
        {
            let tree = self.call("Page.getFrameTree", json!({}), Some(session)).await.unwrap_or_default();
            let page = &tree["frameTree"]["frame"];
            let main = page["id"].as_str().map(|id| (id.to_string(), frame_site(page["url"].as_str().unwrap_or(""))));
            self.requests = Some(Box::new(Loading { main, ..Loading::default() }));
        }
    }

    /// Clear requests started before the upcoming gesture so stale background beacons never stall settle.
    pub(crate) fn reset_loading(&mut self) {
        if let Some(r) = self.requests.as_mut() {
            r.pending.clear();
            r.last = None;
        }
    }

    pub(crate) fn loading(&self) -> bool {
        const MAX_TRACKED_AGE: Duration = Duration::from_millis(1500);
        self.requests.as_ref().is_some_and(|r| {
            r.pending
                .values()
                .any(|(started, is_document)| *is_document || started.elapsed() < MAX_TRACKED_AGE)
                || r.last.is_some_and(|t| t.elapsed() < Duration::from_millis(80))
        })
    }

    /// Fast HTTP-only check that Chrome's DevTools endpoint answers with a browser WebSocket URL.
    pub(crate) async fn version_ready(port: u16, secret: Option<&str>, hold: Option<&str>) -> bool {
        static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
            reqwest::Client::builder()
                .no_proxy()
                .pool_max_idle_per_host(0)
                .timeout(Duration::from_secs(2))
                .build()
                .expect("loopback CDP version client")
        });
        let mut asking = HTTP.get(format!("http://127.0.0.1:{port}/json/version"));
        if let Some(secret) = secret {
            asking = asking.header(crate::browsers::CDP_HEADER, secret);
        }
        if let Some(token) = hold {
            asking = asking.header(HOLD_HEADER, token);
        }
        let Ok(resp) = asking.send().await else { return false };
        let Ok(version) = resp.json::<Value>().await else { return false };
        version
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .is_some_and(|u| u.contains("/devtools/"))
    }

    /// Chrome's DevTools on 127.0.0.1:`port` (the browser container's relay, browser/devtools_relay.py); `hold`: the
    /// token of the payment holding the browser (the relay lets only this connection through meanwhile).
    pub async fn connect(port: u16, hold: Option<&str>) -> Result<Cdp, FillError> {
        Cdp::connect_with(port, crate::browsers::devtools_secret(port), hold).await
    }

    /// `connect` with the browser's secret given (bip-browser-mcp, which reads it from its file: the guard's own look
    /// at the page, browser_mcp.rs `isolated`).
    pub async fn connect_with(port: u16, secret: Option<String>, hold: Option<&str>) -> Result<Cdp, FillError> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
            // no idle connection kept: one open to the DevTools port reads as the browser in use (browser_mcp.rs
            // `devtools_connected`), and its idle stop would wait for the pool's 90 s (review 08/12)
            reqwest::Client::builder()
                .no_proxy()
                .pool_max_idle_per_host(0)
                .timeout(Duration::from_secs(5))
                .build()
                .expect("loopback CDP HTTP client")
        });
        let mut asking = HTTP.get(format!("http://127.0.0.1:{port}/json/version"));
        if let Some(secret) = &secret {
            asking = asking.header(crate::browsers::CDP_HEADER, secret);
        }
        if let Some(token) = hold {
            asking = asking.header(HOLD_HEADER, token);
        }
        let version: Value = asking
            .send()
            .await
            .map_err(|_| FillError::Unreachable)?
            .json()
            .await
            .map_err(|_| FillError::Unreachable)?;
        let url = version.get("webSocketDebuggerUrl").and_then(Value::as_str).ok_or(FillError::Unreachable)?;
        // Chrome names its own address in the container: only the path is kept (the relay sends it on).
        let path = url.find("/devtools/").map(|i| &url[i..]).ok_or(FillError::Unreachable)?;
        let mut request =
            format!("ws://127.0.0.1:{port}{path}").into_client_request().map_err(|_| FillError::Unreachable)?;
        if let Some(token) = hold {
            let value = token.parse().map_err(|_| protocol("bad hold token"))?;
            request.headers_mut().insert(HOLD_HEADER, value);
        }
        if let Some(secret) = secret {
            let value = secret.parse().map_err(|_| protocol("bad DevTools secret"))?;
            request.headers_mut().insert(crate::browsers::CDP_HEADER, value);
        }
        let connecting = tokio_tungstenite::connect_async(request);
        let (ws, _) = tokio::time::timeout(CALL_TIMEOUT, connecting)
            .await
            .map_err(|_| FillError::Unreachable)?
            .map_err(|_| FillError::Unreachable)?;
        Ok(Cdp { ws: Box::new(ws), next: 0, events: VecDeque::new(), click_receipt: None, parent_hold: None, requests: None, leave: false })
    }

    /// An event read while waiting: a « leave this page? » answered when `leave`, everything else kept for `frames`.
    async fn note(&mut self, event: Value) -> Result<(), FillError> {
        let method = event.get("method").and_then(Value::as_str).unwrap_or("");
        if method == "Page.javascriptDialogOpening" {
            let kind = event.get("params").and_then(|p| p.get("type")).and_then(Value::as_str);
            if self.leave && kind == Some("beforeunload") {
                self.next += 1;
                let mut answer =
                    json!({"id": self.next, "method": "Page.handleJavaScriptDialog", "params": {"accept": true}});
                if let Some(session) = event.get("sessionId") {
                    answer["sessionId"] = session.clone();
                }
                self.ws.send(WsMessage::text(answer.to_string())).await.map_err(|_| FillError::Unreachable)?;
            }
            return Ok(());
        }
        if let Some(r) = self.requests.as_mut() {
            if let Some(id) = event.pointer("/params/requestId").and_then(Value::as_str) {
                match method {
                    "Network.requestWillBeSent" => match r.waits_for(&event["params"]) {
                        Some(is_doc) if r.pending.len() < 256 => {
                            r.pending.insert(id.to_owned(), (std::time::Instant::now(), is_doc));
                        }
                        // redirected to another site: no longer waited for
                        None => drop(r.pending.remove(id)),
                        _ => {}
                    },
                    "Network.loadingFinished" | "Network.loadingFailed" if r.pending.remove(id).is_some() => {
                        r.last = Some(std::time::Instant::now());
                    }
                    _ => {}
                }
            }
        }
        if method == "Runtime.bindingCalled" && event["params"]["name"] == "__bipClickReceipt" {
            let p = &event["params"];
            if let (Some(session), Some(ctx), Some(token)) =
                (event["sessionId"].as_str(), p["executionContextId"].as_i64(), p["payload"].as_str())
            {
                self.click_receipt = Some((session.to_owned(), ctx, token.to_owned()));
            }
        }
        if method.starts_with("Target.") {
            self.events.push_back(event);
        }
        Ok(())
    }

    async fn read_one(&mut self, deadline: tokio::time::Instant) -> Result<Option<Value>, FillError> {
        let answer = self.read_one_wiping(deadline, false).await?;
        if let (Some((id, _)), Some(message)) = (&self.parent_hold, &answer) {
            if message["id"].as_u64() == Some(*id) || message["method"] == "Page.frameNavigated"
                || message["method"] == "Runtime.executionContextsCleared"
            {
                self.parent_hold = None;
            }
        }
        Ok(answer)
    }

    /// `read_one`; `wipe`: the frame's raw text overwritten once parsed, when the bridge holds it alone (a snapshot
    /// holds the page's input values, the card's fields once typed: `snapshot`).
    async fn read_one_wiping(&mut self, deadline: tokio::time::Instant, wipe: bool) -> Result<Option<Value>, FillError> {
        loop {
            let message = match tokio::time::timeout_at(deadline, self.ws.next()).await {
                Err(_) => return Ok(None),
                Ok(None) => return Err(FillError::Unreachable),
                Ok(Some(Err(_))) => return Err(FillError::Unreachable),
                Ok(Some(Ok(m))) => m,
            };
            match message {
                WsMessage::Text(text) => {
                    let parsed = serde_json::from_str::<Value>(text.as_str()).map(Some).map_err(|e| protocol(e.to_string()));
                    if wipe {
                        if let Ok(mut raw) = bytes::Bytes::from(text).try_into_mut() {
                            use zeroize::Zeroize;
                            raw.as_mut().zeroize();
                        }
                    }
                    return parsed;
                }
                WsMessage::Close(_) => return Err(FillError::Unreachable),
                _ => continue,
            }
        }
    }

    pub(crate) fn take_click_receipt(&mut self, session: &str, ctx: i64, token: &str) -> bool {
        self.click_receipt.take().is_some_and(|(s, c, t)| s == session && c == ctx && t == token)
    }

    /// Wait for our isolated listener or a completed input without activation.
    /// A page can pause independently, even in a timer before the input arrives.
    pub(crate) async fn dispatch_to_guard(
        &mut self,
        session: &str,
        frame: &str,
        method: &str,
        input: Value,
        token: &str,
    ) -> Result<bool, FillError> {
        let id = self.send_command(method, input, Some(session)).await?;
        let guard = format!("bipFrameGuard_{token}");
        let deadline = tokio::time::Instant::now() + CALL_TIMEOUT;
        while let Some(answer) = self.read_one(deadline).await? {
            if answer["id"] == id {
                return if answer.get("error").is_some() { Err(protocol("input failed")) } else { Ok(false) };
            }
            let params = &answer["params"];
            if answer["sessionId"] == frame && answer["method"] == "Debugger.paused" {
                if params["callFrames"][0]["functionName"] == guard {
                    return Ok(true);
                }
                // Do not wait for the resume reply: the input acknowledgement
                // or our own pause may arrive first.
                self.send_command("Debugger.resume", json!({}), Some(frame)).await?;
                continue;
            }
            if (answer["method"] == "Target.detachedFromTarget" && params["sessionId"] == frame)
                || (answer["sessionId"] == session && answer["method"] == "Page.frameNavigated"
                    && params["frame"].get("parentId").is_none())
            {
                self.note(answer).await?;
                return Err(protocol("frame navigated during input"));
            }
            if answer.get("method").is_some() {
                self.note(answer).await?;
            }
        }
        Err(protocol("input timed out"))
    }

    /// The parent renderer reports its deadline *during* the final check.
    /// Waiting for the evaluation reply would reopen the race with page JS.
    pub(crate) async fn parent_click_deadline(
        &mut self,
        session: &str,
        ctx: i64,
        expression: String,
        token: &str,
    ) -> Result<Option<f64>, FillError> {
        let started = std::time::Instant::now();
        let params = json!({"expression":expression, "contextId":ctx, "timeout":PARENT_HOLD_MS + 500});
        let id = self.send_command("Runtime.evaluate", params, Some(session)).await?;
        let deadline = tokio::time::Instant::now() + CALL_TIMEOUT;
        while let Some(answer) = self.read_one(deadline).await? {
            if answer["id"] == id {
                break;
            }
            let p = &answer["params"];
            if answer["sessionId"] == session && answer["method"] == "Runtime.bindingCalled"
                && p["executionContextId"] == ctx && p["name"] == "__bipParentReady"
            {
                let until = p["payload"].as_str().and_then(|s| s.strip_prefix(token))
                    .and_then(|s| s.parse::<f64>().ok()).filter(|t| t.is_finite());
                if until.is_some() {
                    self.parent_hold = Some((id, started));
                }
                return Ok(until);
            }
            if answer.get("method").is_some() {
                self.note(answer).await?;
            }
        }
        Ok(None)
    }

    /// Only interrupt our own still-running isolated evaluation. A reply
    /// or navigation cancels the hold. After a stall leave the watchdog to
    /// finish it rather than risk interrupting the next page task.
    pub(crate) async fn finish_parent_click(&mut self, session: &str) {
        if let Some((_, started)) = self.parent_hold.take() {
            if started.elapsed() < Duration::from_millis(PARENT_HOLD_MS / 2) {
                let _ = self.call("Runtime.terminateExecution", json!({}), Some(session)).await;
            }
        }
    }

    /// Background Chrome queues pointer movement until the next paint, often five seconds away.
    /// Request a frame outside the viewport. No page pixels are read or returned to the caller.
    /// Still wait for the real mouse acknowledgement before the guard rechecks the hit target.
    pub(crate) async fn move_pointer(&mut self, session: &str, x: f64, y: f64, hidden: bool) -> Result<(), FillError> {
        let method = "Input.dispatchMouseEvent";
        let id = self.send_command(method, json!({"type":"mouseMoved", "x":x, "y":y}), Some(session)).await?;
        if hidden {
            self.send_command(
                "Page.captureScreenshot",
                json!({"clip":{"x":-5,"y":-5,"width":1,"height":1,"scale":1}}),
                Some(session),
            )
            .await?;
        }
        self.command_result(method, id, Some(session)).await.map(|_| ())
    }

    async fn send_command(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<u64, FillError> {
        self.next += 1;
        let id = self.next;
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            message["sessionId"] = json!(s);
        }
        self.ws.send(WsMessage::text(message.to_string())).await.map_err(|_| FillError::Unreachable)?;
        Ok(id)
    }

    /// One command (in `session` when given); its result, or the browser's error message.
    pub async fn call(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<Value, FillError> {
        let id = self.send_command(method, params, session).await?;
        self.command_result(method, id, session).await
    }

    async fn command_result(&mut self, method: &str, id: u64, session: Option<&str>) -> Result<Value, FillError> {
        let deadline = tokio::time::Instant::now() + CALL_TIMEOUT;
        loop {
            let Some(answer) = self.read_one(deadline).await? else {
                return Err(protocol(format!("{method}: no answer")));
            };
            if answer.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(error) = answer.get("error") {
                    let text = error.get("message").and_then(Value::as_str).unwrap_or("error");
                    return Err(protocol(format!("{method}: {text}")));
                }
                return Ok(answer.get("result").cloned().unwrap_or(json!({})));
            }
            // Chrome can acknowledge input just before navigation destroys
            // the frame. A pending Debugger.disable on that session will
            // never receive a reply. Preserve the event for frame tracking.
            if answer["method"] == "Target.detachedFromTarget"
                && session.is_some_and(|s| answer["params"]["sessionId"] == s)
            {
                self.note(answer).await?;
                return Err(protocol(format!("{method}: session detached")));
            }
            if answer.get("method").is_some() {
                self.note(answer).await?;
            }
        }
    }

    /// `DOMSnapshot.captureSnapshot` in `session` (page_snapshot.rs `STYLES`), read at once and wiped: the answer holds
    /// every input's live value (the card's fields once typed), never kept, logged or passed on. Its raw frame is
    /// overwritten too when the connection holds it alone (best effort: the websocket's own buffers are not reachable).
    pub async fn snapshot(
        &mut self,
        session: &str,
        card: Option<&crate::page_snapshot::CardSeen>,
    ) -> Result<Vec<crate::page_snapshot::DocText>, FillError> {
        self.next += 1;
        let id = self.next;
        let params = json!({"computedStyles": crate::page_snapshot::STYLES, "includeDOMRects": true,
                            "includeTextColorOpacities": true});
        let message = json!({"id": id, "method": "DOMSnapshot.captureSnapshot", "params": params, "sessionId": session});
        self.ws.send(WsMessage::text(message.to_string())).await.map_err(|_| FillError::Unreachable)?;
        let deadline = tokio::time::Instant::now() + CALL_TIMEOUT;
        loop {
            let Some(mut answer) = self.read_one_wiping(deadline, true).await? else {
                return Err(protocol("DOMSnapshot.captureSnapshot: no answer"));
            };
            if answer.get("id").and_then(Value::as_u64) == Some(id) {
                let read = match answer.get("result") {
                    Some(result) if answer.get("error").is_none() => Ok(crate::page_snapshot::read_snapshot(result, card)),
                    _ => Err(protocol("DOMSnapshot.captureSnapshot: refused")),
                };
                crate::page_snapshot::wipe(&mut answer);
                return read;
            }
            if answer.get("method").is_some() {
                self.note(answer).await?;
            }
        }
    }

    /// One command sent, its answer not waited for (`Page.crash`: none comes).
    async fn send_only(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<(), FillError> {
        self.next += 1;
        let mut message = json!({"id": self.next, "method": method, "params": params});
        if let Some(s) = session {
            message["sessionId"] = json!(s);
        }
        self.ws.send(WsMessage::text(message.to_string())).await.map_err(|_| FillError::Unreachable)
    }

    /// Events coming in for `wait`.
    async fn drain(&mut self, wait: Duration) -> Result<(), FillError> {
        let deadline = tokio::time::Instant::now() + wait;
        while let Some(event) = self.read_one(deadline).await? {
            if event.get("method").is_some() {
                self.note(event).await?;
            }
        }
        Ok(())
    }

    /// Pipeline multiple CDP commands over the same WebSocket and collect all replies within `timeout`.
    pub(crate) async fn call_batch(
        &mut self,
        calls: &[(&str, Value, Option<&str>)],
        timeout: Duration,
    ) -> Result<Vec<Option<Value>>, FillError> {
        if calls.is_empty() {
            return Ok(Vec::new());
        }
        let mut by_id = std::collections::HashMap::with_capacity(calls.len());
        let mut out = vec![None; calls.len()];
        for (idx, (method, params, session)) in calls.iter().enumerate() {
            let id = self.send_command(method, params.clone(), *session).await?;
            by_id.insert(id, idx);
        }
        let deadline = tokio::time::Instant::now() + timeout;
        while !by_id.is_empty() {
            let Some(answer) = self.read_one(deadline).await? else { break };
            if let Some(id) = answer.get("id").and_then(Value::as_u64) {
                if let Some(idx) = by_id.remove(&id) {
                    if answer.get("error").is_none() {
                        out[idx] = Some(answer.get("result").cloned().unwrap_or(json!({})));
                    }
                }
                continue;
            }
            if answer.get("method").is_some() {
                self.note(answer).await?;
            }
        }
        Ok(out)
    }

    /// Discover all child frames (same-process and out-of-process iframes) on an already-attached session.
    pub(crate) async fn child_frame_targets(
        &mut self,
        main_session: &str,
        main_tree: &Value,
        known_children: &mut Vec<String>,
    ) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut frames = Vec::new();
        frames_of(main_tree.get("frameTree").unwrap_or(&Value::Null), None, None, &mut frames);
        for (id, _url, parent) in frames {
            if parent.is_some() {
                out.push((main_session.to_string(), id));
            }
        }
        let mut sessions = vec![main_session.to_string()];
        sessions.extend(known_children.iter().cloned());
        let mut index = 0;
        let auto = json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true});
        while index < sessions.len() && index < MAX_SESSIONS {
            let session = sessions[index].clone();
            index += 1;
            if index > 1 {
                let Ok(tree) = self.call("Page.getFrameTree", json!({}), Some(&session)).await else {
                    continue;
                };
                let mut sub = Vec::new();
                frames_of(tree.get("frameTree").unwrap_or(&Value::Null), None, None, &mut sub);
                for (id, _, _) in sub {
                    out.push((session.clone(), id));
                }
            }
            if self.call("Target.setAutoAttach", auto.clone(), Some(&session)).await.is_err() {
                continue;
            }
            let _ = self.drain(Duration::ZERO).await;
            while let Some(event) = self.events.pop_front() {
                if event.get("method").and_then(Value::as_str) != Some("Target.attachedToTarget") {
                    continue;
                }
                let params = event.get("params").cloned().unwrap_or(Value::Null);
                let kind = params.get("targetInfo").and_then(|t| t.get("type")).and_then(Value::as_str);
                if let (Some("iframe"), Some(child)) = (kind, params.get("sessionId").and_then(Value::as_str)) {
                    if !sessions.iter().any(|s| s == child) {
                        sessions.push(child.to_string());
                        if !known_children.iter().any(|s| s == child) {
                            known_children.push(child.to_string());
                        }
                    }
                }
            }
        }
        out
    }

    /// An expression's value in a world (`context`) of a session.
    pub async fn evaluate(&mut self, session: &str, context: i64, expression: &str) -> Result<Value, FillError> {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({"expression": expression, "contextId": context, "returnByValue": true, "awaitPromise": false}),
                Some(session),
            )
            .await?;
        if let Some(details) = result.get("exceptionDetails") {
            let text = details.get("text").and_then(Value::as_str).unwrap_or("exception");
            return Err(protocol(format!("script: {text}")));
        }
        Ok(result.get("result").and_then(|r| r.get("value")).cloned().unwrap_or(Value::Null))
    }
}

/// The agent's current tab, attached.
pub struct Page {
    pub cdp: Cdp,
    pub session: String,
    /// The tab's target id (the same across reloads and navigations).
    pub target: String,
    /// The out-of-process frames' sessions found so far, each with the frame it was attached under when Chrome said:
    /// Chrome reports each one once per connection, and a page is looked at several times while its form appears
    /// (card_pay.rs).
    children: Vec<(String, Option<String>)>,
    /// The fields `fill` typed into (or began to), in order: what `clear` empties afterwards.
    pub typed: Vec<Typed>,
}

/// One frame of the page as a session reports it: the session that reaches it, its id, its address and the frame
/// above it (None: the page's main frame, or not said).
#[derive(Debug, Clone, PartialEq)]
pub struct FrameSeen {
    pub session: String,
    pub id: String,
    pub url: String,
    pub parent: Option<String>,
}

/// The frames of a frame tree, each with the frame above it: its parent in the tree, else (the tree's root, an
/// out-of-process frame in its own session) the `parentId` Chrome gives it, else `root_parent`.
fn frames_of(tree: &Value, parent: Option<&str>, root_parent: Option<&str>, out: &mut Vec<(String, String, Option<String>)>) {
    let mut own = None;
    if let Some(frame) = tree.get("frame") {
        let id = frame.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let url = frame.get("url").and_then(Value::as_str).unwrap_or("").to_string();
        let above = parent
            .map(str::to_string)
            .or_else(|| frame.get("parentId").and_then(Value::as_str).map(str::to_string))
            .or_else(|| root_parent.map(str::to_string));
        if !id.is_empty() {
            out.push((id.clone(), url, above));
            own = Some(id);
        }
    }
    if let Some(Value::Array(children)) = tree.get("childFrames") {
        for child in children {
            frames_of(child, own.as_deref(), None, out);
        }
    }
}

/// The addresses of the frames above `frame`, nearest first, from what the sessions reported (`frames`): the main
/// frame's (no parent) ends it; a parent nobody reported is `UNKNOWN_FRAME`.
pub fn ancestors_of(frame: &str, seen: &[FrameSeen]) -> Vec<String> {
    let parent_of = |id: &str| seen.iter().filter(|f| f.id == id).find_map(|f| f.parent.clone());
    let mut out = Vec::new();
    let mut at = parent_of(frame);
    while let Some(parent) = at {
        if out.len() > 32 {
            out.push(UNKNOWN_FRAME.to_string());
            break;
        }
        match seen.iter().find(|f| f.id == parent) {
            Some(above) => out.push(above.url.clone()),
            None => {
                out.push(UNKNOWN_FRAME.to_string());
                break;
            }
        }
        at = parent_of(&parent);
    }
    out
}

/// The page targets in a `Target.getTargets` answer: (target id, at an address of Chrome's own UI).
fn page_targets(targets: &Value) -> Vec<(String, bool)> {
    targets
        .get("targetInfos")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|t| t.get("type").and_then(Value::as_str) == Some("page"))
                .filter_map(|t| {
                    let url = t.get("url").and_then(Value::as_str).unwrap_or("");
                    Some((t.get("targetId").and_then(Value::as_str)?.to_string(), crate::desktop_page::chrome_ui(url)))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The browser's tabs, their target ids: its pages but Chrome's own UI (desktop_page.rs `chrome_ui`: the address
/// bar's suggestion popup, a page with no window since Chrome 157, which comes back as soon as it is closed), told by
/// its address and its having no window: a real tab sent to such an address (an error page that keeps it) is a tab
/// like any other (review of 13/11). A payment never waits for Chrome's UI to close, nor leaves it on an empty page.
pub async fn tab_targets(cdp: &mut Cdp) -> Result<Vec<String>, FillError> {
    let targets = cdp.call("Target.getTargets", json!({}), None).await?;
    let mut tabs = Vec::new();
    for (id, ui) in page_targets(&targets) {
        if ui {
            match cdp.call("Browser.getWindowForTarget", json!({"targetId": id}), None).await {
                Ok(_) => {}
                Err(FillError::Protocol(_)) => continue, // no window: Chrome's own UI
                Err(other) => return Err(other),
            }
        }
        tabs.push(id);
    }
    Ok(tabs)
}

/// A web address's origin (`https://shop.example`), None for anything else (about:, chrome:, data:…).
fn web_origin(address: &str) -> Option<String> {
    let parsed = url::Url::parse(address).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.origin().ascii_serialization())
}

impl Page {
    /// The tab the agent is on: the only web page, else the visible one.
    pub async fn open(port: u16, hold: Option<&str>) -> Result<Page, FillError> {
        let mut cdp = Cdp::connect(port, hold).await?;
        let targets = cdp.call("Target.getTargets", json!({}), None).await?;
        let pages: Vec<String> = targets
            .get("targetInfos")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|t| t.get("type").and_then(Value::as_str) == Some("page"))
                    .filter(|t| {
                        let url = t.get("url").and_then(Value::as_str).unwrap_or("");
                        url.starts_with("https://") || url.starts_with("http://")
                    })
                    .filter_map(|t| t.get("targetId").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let mut chosen: Option<(String, String)> = None;
        for target in &pages {
            let attached =
                cdp.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None).await?;
            let session = attached.get("sessionId").and_then(Value::as_str).unwrap_or("").to_string();
            if pages.len() == 1 {
                chosen = Some((session, target.clone()));
                break;
            }
            let visible = cdp
                .call(
                    "Runtime.evaluate",
                    json!({"expression": "document.visibilityState", "returnByValue": true}),
                    Some(&session),
                )
                .await
                .ok()
                .and_then(|r| r.get("result").and_then(|r| r.get("value")).and_then(Value::as_str).map(str::to_string));
            if chosen.is_none() && visible.as_deref() == Some("visible") {
                chosen = Some((session, target.clone()));
            } else {
                let _ = cdp.call("Target.detachFromTarget", json!({"sessionId": session}), None).await;
            }
        }
        let (session, target) = chosen.ok_or(FillError::NoPage)?;
        Ok(Page { cdp, session, target, children: Vec::new(), typed: Vec::new() })
    }

    /// The tab `target` (the one a card was typed into), whatever it shows now; `NoPage` when it is closed.
    pub async fn attach(port: u16, hold: Option<&str>, target: &str) -> Result<Page, FillError> {
        Page::attach_with(Cdp::connect(port, hold).await?, target).await
    }

    /// `attach` through a connection already made (bip-browser-mcp's, with the browser's secret from its file).
    pub async fn attach_with(mut cdp: Cdp, target: &str) -> Result<Page, FillError> {
        let attached = cdp
            .call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None)
            .await
            .map_err(|_| FillError::NoPage)?;
        let session = attached.get("sessionId").and_then(Value::as_str).unwrap_or("").to_string();
        if session.is_empty() {
            return Err(FillError::NoPage);
        }
        Ok(Page { cdp, session, target: target.to_string(), children: Vec::new(), typed: Vec::new() })
    }

    /// The main frame's document: its loader id changes with each new document (a reload, a navigation), not when a
    /// one-page site only changes its address.
    pub async fn loader(&mut self) -> Result<String, FillError> {
        let session = self.session.clone();
        let tree = self.cdp.call("Page.getFrameTree", json!({}), Some(&session)).await?;
        Ok(tree
            .get("frameTree")
            .and_then(|t| t.get("frame"))
            .and_then(|f| f.get("loaderId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string())
    }

    /// A document the agent never touched, for the payment (only under the payment's hold, card_pay.rs). Every other
    /// tab is closed first (an opener, a popup or a sibling of the same site could reach into the reloaded page and
    /// plant its script again), the site's service workers are removed (one registered from the agent's script could
    /// answer the reload, or the payment's own request, with what it likes), then the page is reloaded bypassing the
    /// cache and its new document waited for (`wait` at most). Its address once loaded.
    ///
    /// Nothing of the agent's runs in it: scripts are per document, so what the agent ran in the old one is gone; the
    /// agent's tools can't register a script for every new document (the browser's MCP server runs without its
    /// cdp-functions and dynamic-hooks sections, browser/mcp.sh), and what a DevTools connection registered dies with
    /// it (the relay closed them all when the hold started); its tool calls wait (hold_gate.py), and card_pay.rs waits
    /// for those already running before calling this. `Stopped` as soon as `still` says the payment was stopped.
    pub async fn fresh(&mut self, wait: Duration, still: Still<'_>) -> Result<String, FillError> {
        self.alone().await?;
        let url = self.url().await?;
        let origin = url::Url::parse(&url).map(|u| u.origin().ascii_serialization()).map_err(|_| protocol("no origin"))?;
        let session = self.session.clone();
        let clear = json!({"origin": origin, "storageTypes": "service_workers"});
        self.cdp.call("Storage.clearDataForOrigin", clear, Some(&session)).await?;
        self.cdp.leave = true;
        self.cdp.call("Page.enable", json!({}), Some(&session)).await?;
        let before = self.loader().await?;
        self.cdp.call("Page.reload", json!({"ignoreCache": true}), Some(&session)).await?;
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            if !still() {
                self.cdp.leave = false;
                return Err(FillError::Stopped);
            }
            if self.loader().await.is_ok_and(|now| now != before) {
                let state = self
                    .cdp
                    .call(
                        "Runtime.evaluate",
                        json!({"expression": "document.readyState", "returnByValue": true}),
                        Some(&session),
                    )
                    .await
                    .ok()
                    .and_then(|r| r.get("result")?.get("value")?.as_str().map(str::to_string));
                if matches!(state.as_deref(), Some("interactive" | "complete")) {
                    break;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                self.cdp.leave = false;
                return Err(protocol("the page did not load again"));
            }
            self.cdp.drain(POLL).await?;
        }
        self.cdp.leave = false;
        self.url().await
    }

    /// Every other tab closed: none of the same site can reach into this one.
    pub async fn alone(&mut self) -> Result<(), FillError> {
        for other in self.other_tabs().await? {
            let _ = self.cdp.call("Target.closeTarget", json!({"targetId": other}), None).await;
        }
        let mut tries = 0;
        while !self.other_tabs().await?.is_empty() {
            tries += 1;
            if tries > 15 {
                return Err(protocol("another tab would not close"));
            }
            self.cdp.drain(POLL).await?;
        }
        Ok(())
    }

    /// The person's take-over of a page that can't be reloaded (browsers.rs `fresh_for_person`: one that keeps
    /// navigating, a dialog left open, a script that never yields, an error page; 18/11, Alex locked out of Vie's
    /// browser): a new tab opened on an empty page, every other tab closed (the documents a script ran on gone with
    /// them, as `fresh` closes the others), then the new tab sent to `url` by a plain GET when it is a web address
    /// (not waited for: a page that loops goes on looping in the person's hand, its own « continue » link to click).
    /// Only through the browser's endpoint, never a renderer's answer: a busy page can't hold it up. The new tab's id.
    ///
    /// `scripted`: the sites the agent's scripts ran on (browsers.rs `Scripted::origins`), their service workers removed
    /// too, though no tab shows them any more.
    pub async fn fresh_tab(
        port: u16,
        hold: Option<&str>,
        url: Option<&str>,
        scripted: &[String],
    ) -> Result<String, FillError> {
        let mut cdp = Cdp::connect(port, hold).await?;
        let created = cdp.call("Target.createTarget", json!({"url": "about:blank"}), None).await?;
        let fresh = created.get("targetId").and_then(Value::as_str).ok_or_else(|| protocol("no new tab"))?.to_string();
        // the sites the tabs show (Chrome's own list, no renderer asked), their service workers removed below
        let mut origins: Vec<String> = Vec::new();
        let listed = cdp.call("Target.getTargets", json!({}), None).await?;
        let shown = listed.get("targetInfos").and_then(Value::as_array).cloned().unwrap_or_default();
        let addresses = shown.iter().filter_map(|t| t.get("url").and_then(Value::as_str)).chain(url);
        for address in addresses.chain(scripted.iter().map(String::as_str)) {
            if let Some(origin) = web_origin(address).filter(|o| !origins.contains(o)) {
                origins.push(origin);
            }
        }
        // Each tab asked to close once (a second `Target.closeTarget` starts its closing again: asked every 300 ms, a
        // busy page's tab never closed), then, still there, its page stopped and asked once more.
        let started = tokio::time::Instant::now();
        let (mut asked, mut stopped): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
        loop {
            let others: Vec<String> = tab_targets(&mut cdp).await?.into_iter().filter(|t| *t != fresh).collect();
            if others.is_empty() {
                break;
            }
            if started.elapsed() >= FRESH_TAB_CLOSE {
                return Err(protocol(format!("{} other tab(s) would not close: {}", others.len(), others.join(", "))));
            }
            for other in others {
                let stop = started.elapsed() >= FRESH_TAB_STOP && !stopped.contains(&other);
                if asked.contains(&other) && !stop {
                    continue;
                }
                if stop {
                    // its page never let it close: its script stopped (V8's interrupt reaches a busy page), then its
                    // renderer, no answer waited for (it dies with it)
                    let attach = json!({"targetId": other, "flatten": true});
                    let attached = cdp.call("Target.attachToTarget", attach, None).await.ok();
                    let session = attached.and_then(|a| a.get("sessionId").and_then(Value::as_str).map(str::to_string));
                    if let Some(session) = session {
                        cdp.send_only("Runtime.terminateExecution", json!({}), Some(&session)).await?;
                        cdp.send_only("Page.crash", json!({}), Some(&session)).await?;
                        tracing::info!(tab = %other, "fresh tab: an older tab whose page never let it close stopped");
                    }
                    stopped.push(other.clone());
                }
                if let Err(e) = cdp.call("Target.closeTarget", json!({"targetId": other}), None).await {
                    tracing::info!(tab = %other, error = %e, "fresh tab: an older tab not closed yet");
                }
                asked.push(other);
            }
            cdp.drain(Duration::from_millis(300)).await?;
        }
        // A service worker the agent's script registered would answer the address opened again and plant its script
        // under the person's hand (review of 18/11, F1): every such site's workers and their caches removed first, as
        // `fresh` does before its reload; when that can't be done the new tab stays empty.
        // (through the new tab: Chrome's browser endpoint answers « Internal error » to it)
        let mut page = Page::attach_with(cdp, &fresh).await?;
        let session = page.session.clone();
        let mut cleared = true;
        for origin in &origins {
            let clear = json!({"origin": origin, "storageTypes": "service_workers,cache_storage"});
            if let Err(e) = page.cdp.call("Storage.clearDataForOrigin", clear, Some(&session)).await {
                tracing::warn!(origin = %origin, error = %e, "fresh tab: a site's service workers not removed");
                cleared = false;
            }
        }
        if !cleared {
            tracing::warn!("fresh tab: left empty (a site's service workers could not be removed)");
            return Ok(fresh);
        }
        if let Some(url) = url.filter(|u| u.starts_with("https://") || u.starts_with("http://")) {
            // the scripted documents are gone already: an address that won't load leaves the person an empty tab
            if let Err(e) = page.cdp.call("Page.navigate", json!({"url": url}), Some(&session)).await {
                tracing::warn!(error = %e, "fresh tab: its page not opened again");
            }
        }
        Ok(fresh)
    }

    /// The service workers and cache storage of `origins` removed (the sites the agent's scripts ran on, browsers.rs
    /// `fresh_for_person`): a worker one of its scripts registered answers that site's pages and requests later, under
    /// the person's hand, even once no tab shows the site (review pass 2 of fix-takeover-not-fresh). Never cookies,
    /// localStorage or IndexedDB: the person's logins stay. Through a tab's session (Chrome's browser endpoint answers
    /// « Internal error » to it); an empty one opened for it, then closed, when there is no tab. Every origin tried;
    /// the last failure said.
    pub async fn clear_workers(port: u16, hold: Option<&str>, origins: &[String]) -> Result<(), FillError> {
        if origins.is_empty() {
            return Ok(());
        }
        let mut cdp = Cdp::connect(port, hold).await?;
        let (target, opened) = match tab_targets(&mut cdp).await?.into_iter().next() {
            Some(tab) => (tab, false),
            None => {
                let created = cdp.call("Target.createTarget", json!({"url": "about:blank"}), None).await?;
                let id = created.get("targetId").and_then(Value::as_str).ok_or_else(|| protocol("no new tab"))?;
                (id.to_string(), true)
            }
        };
        let mut page = Page::attach_with(cdp, &target).await?;
        let session = page.session.clone();
        let mut failed = None;
        for origin in origins {
            let clear = json!({"origin": origin, "storageTypes": "service_workers,cache_storage"});
            if let Err(e) = page.cdp.call("Storage.clearDataForOrigin", clear, Some(&session)).await {
                tracing::warn!(origin = %origin, error = %e, "a scripted site's service workers not removed");
                failed = Some(e);
            }
        }
        if opened {
            let _ = page.cdp.call("Target.closeTarget", json!({"targetId": target}), None).await;
        }
        failed.map_or(Ok(()), Err)
    }

    /// The browser's other tabs (and windows, popups): their target ids.
    async fn other_tabs(&mut self) -> Result<Vec<String>, FillError> {
        Ok(tab_targets(&mut self.cdp).await?.into_iter().filter(|id| *id != self.target).collect())
    }

    /// The tab left on an empty page: the document the card was typed into is gone for good (its fields emptied
    /// first, `clear`). When the page won't leave, the tab is closed.
    pub async fn blank(&mut self) -> Result<(), FillError> {
        let session = self.session.clone();
        self.cdp.leave = true;
        let _ = self.cdp.call("Page.enable", json!({}), Some(&session)).await;
        let navigated = self.cdp.call("Page.navigate", json!({"url": "about:blank"}), Some(&session)).await.is_ok();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while navigated && tokio::time::Instant::now() < deadline {
            if self.url().await.is_ok_and(|u| u == "about:blank") {
                self.cdp.leave = false;
                return Ok(());
            }
            self.cdp.drain(POLL).await?;
        }
        self.cdp.leave = false;
        let target = self.target.clone();
        self.cdp.call("Target.closeTarget", json!({"targetId": target}), None).await.map(|_| ())
    }

    /// The tab's history forgotten (`Page.resetNavigationHistory`: only the page shown is left in it), so that
    /// « back » can't bring the document the card was typed into again, from the back/forward cache with its values or
    /// fetched again with its form's values restored (fix review 11/11, B2). Done before the hold is lifted.
    pub async fn forget_history(&mut self) -> Result<(), FillError> {
        let session = self.session.clone();
        self.cdp.call("Page.resetNavigationHistory", json!({}), Some(&session)).await.map(|_| ())
    }

    /// The tab closed (when its history can't be forgotten).
    pub async fn close(&mut self) -> Result<(), FillError> {
        let target = self.target.clone();
        self.cdp.call("Target.closeTarget", json!({"targetId": target}), None).await.map(|_| ())
    }

    /// Every tab of the browser left on an empty page, its history forgotten (closed when either can't be done), for
    /// a payment's hold whose fields and tab nobody knows any more: one a stopped bridge left (card_pay.rs
    /// `end_stale_holds`). `hold`: the hold's token. The number of tabs left.
    pub async fn leave_every_tab(port: u16, hold: &str) -> Result<usize, FillError> {
        let mut cdp = Cdp::connect(port, Some(hold)).await?;
        let tabs = tab_targets(&mut cdp).await?;
        for target in &tabs {
            let attached = cdp.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None).await;
            let session = attached
                .ok()
                .and_then(|a| a.get("sessionId").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_default();
            if session.is_empty() {
                cdp.call("Target.closeTarget", json!({"targetId": target}), None).await?;
                continue;
            }
            let mut page = Page { cdp, session, target: target.clone(), children: Vec::new(), typed: Vec::new() };
            // left on an empty page, or closed (`blank`); an error: neither could be done
            let left = page.blank().await;
            if left.is_ok() && page.forget_history().await.is_err() {
                page.close().await?;
            }
            cdp = page.cdp;
            left?;
        }
        Ok(tabs.len())
    }

    /// The tab's history and the index of the page shown in it (`Page.getNavigationHistory`), for `reached_from`.
    pub async fn history(&mut self) -> Result<(Vec<Visit>, usize), FillError> {
        let session = self.session.clone();
        let got = self.cdp.call("Page.getNavigationHistory", json!({}), Some(&session)).await?;
        let current = got.get("currentIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
        let text = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let entries = got
            .get("entries")
            .and_then(Value::as_array)
            .map(|items| items.iter().map(|e| Visit { url: text(e, "url"), transition: text(e, "transitionType") }).collect())
            .unwrap_or_default();
        Ok((entries, current))
    }

    /// The main frame's id.
    async fn main_frame(&mut self) -> Result<String, FillError> {
        let session = self.session.clone();
        let tree = self.cdp.call("Page.getFrameTree", json!({}), Some(&session)).await?;
        tree.get("frameTree")
            .and_then(|t| t.get("frame"))
            .and_then(|f| f.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| protocol("no main frame"))
    }

    /// The page's address as Chrome knows it (its main frame), not as the page or the agent says.
    pub async fn url(&mut self) -> Result<String, FillError> {
        let session = self.session.clone();
        let tree = self.cdp.call("Page.getFrameTree", json!({}), Some(&session)).await?;
        tree.get("frameTree")
            .and_then(|t| t.get("frame"))
            .and_then(|f| f.get("url"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| protocol("no main frame"))
    }

    /// Every frame of the page, with the session that reaches it and the frame above it: the page's own, then each
    /// out-of-process frame's.
    pub async fn frames(&mut self) -> Result<Vec<FrameSeen>, FillError> {
        self.frames_waiting(ATTACH_WAIT).await
    }

    /// `frames`, waiting `wait` for out-of-process frames to be reported after each session's auto-attach (Chrome
    /// reports those already there before it answers; the wait is for frames still being made). bip-browser-mcp's
    /// look before a page read (`conceal_frames`) waits for none.
    pub async fn frames_waiting(&mut self, wait: Duration) -> Result<Vec<FrameSeen>, FillError> {
        let mut sessions = vec![self.session.clone()];
        sessions.extend(self.children.iter().map(|(s, _)| s.clone()));
        let mut gone = Vec::new();
        let mut out = Vec::new();
        let mut index = 0;
        while index < sessions.len() && index < MAX_SESSIONS {
            let session = sessions[index].clone();
            index += 1;
            let Ok(tree) = self.cdp.call("Page.getFrameTree", json!({}), Some(&session)).await else {
                gone.push(session); // a frame closed or navigated away: its session ended
                continue;
            };
            let mut frames = Vec::new();
            let attached_under = self.children.iter().find(|(s, _)| *s == session).and_then(|(_, p)| p.clone());
            frames_of(tree.get("frameTree").unwrap_or(&Value::Null), None, attached_under.as_deref(), &mut frames);
            out.extend(frames.into_iter().map(|(id, url, parent)| FrameSeen { session: session.clone(), id, url, parent }));
            let auto = json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true});
            if self.cdp.call("Target.setAutoAttach", auto, Some(&session)).await.is_err() {
                continue;
            }
            self.cdp.drain(wait).await?;
            while let Some(event) = self.cdp.events.pop_front() {
                if event.get("method").and_then(Value::as_str) != Some("Target.attachedToTarget") {
                    continue;
                }
                let params = event.get("params").cloned().unwrap_or(Value::Null);
                let kind = params.get("targetInfo").and_then(|t| t.get("type")).and_then(Value::as_str);
                if let (Some("iframe"), Some(child)) = (kind, params.get("sessionId").and_then(Value::as_str)) {
                    if !sessions.iter().any(|s| s == child) {
                        sessions.push(child.to_string());
                        // the frame it is attached under, when Chrome says (its root frame's `parentId` says it too)
                        let parent = params
                            .get("targetInfo")
                            .and_then(|t| t.get("parentFrameId"))
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        self.children.push((child.to_string(), parent));
                    }
                }
            }
        }
        let main = self.session.clone();
        self.children.retain(|(s, _)| *s != main && !gone.contains(s) && sessions.contains(s));
        Ok(out)
    }

    /// The card's fields, one of each kind (`pick`), from every frame (to look for them, or empty them).
    pub async fn fields(&mut self) -> Result<Vec<Field>, FillError> {
        Ok(pick(&self.found().await?, None))
    }

    /// The card's fields a card may be typed into: one of each kind from the frames `rule` allows.
    pub async fn fields_in(&mut self, rule: &Frames) -> Result<Vec<Field>, FillError> {
        Ok(pick(&self.found().await?, Some(rule)))
    }

    /// Every card field of every frame, frame by frame (a frame seen twice keeps the reading that found the most).
    pub async fn found(&mut self) -> Result<Vec<Field>, FillError> {
        let mut found: Vec<(String, Vec<Field>)> = Vec::new();
        let seen = self.frames().await?;
        for FrameSeen { session, id: frame_id, url: frame_url, .. } in seen.clone() {
            let ancestors = ancestors_of(&frame_id, &seen);
            let world = json!({"frameId": frame_id, "worldName": WORLD, "grantUniveralAccess": false});
            let Ok(created) = self.cdp.call("Page.createIsolatedWorld", world, Some(&session)).await else { continue };
            let Some(context) = created.get("executionContextId").and_then(Value::as_i64) else { continue };
            let expression = format!("{SCRIPT}\n;globalThis.__bipPay.detect()");
            let Ok(Value::Array(items)) = self.cdp.evaluate(&session, context, &expression).await else { continue };
            let fields: Vec<Field> = items
                .iter()
                .filter_map(|item| {
                    Some(Field {
                        session: session.clone(),
                        context,
                        frame: frame_id.clone(),
                        frame_url: frame_url.clone(),
                        index: item.get("i")?.as_u64()?,
                        kind: item.get("kind")?.as_str()?.to_string(),
                        tag: item.get("tag").and_then(Value::as_str).unwrap_or("input").to_string(),
                        fmt: item.get("fmt").and_then(Value::as_str).unwrap_or("").to_string(),
                        empty: item.get("empty").and_then(Value::as_bool).unwrap_or(true),
                        ancestors: ancestors.clone(),
                    })
                })
                .collect();
            match found.iter_mut().find(|(id, _)| *id == frame_id) {
                Some((_, kept)) if kept.len() >= fields.len() => {}
                Some((_, kept)) => *kept = fields,
                None => found.push((frame_id, fields)),
            }
        }
        Ok(found.into_iter().flat_map(|(_, f)| f).collect())
    }

    async fn object(&mut self, field: &Field) -> Option<String> {
        let result = self
            .cdp
            .call(
                "Runtime.evaluate",
                json!({"expression": format!("globalThis.__bipPay.el({})", field.index), "contextId": field.context}),
                Some(&field.session),
            )
            .await
            .ok()?;
        result.get("result").and_then(|r| r.get("objectId")).and_then(Value::as_str).map(str::to_string)
    }

    async fn holds(&mut self, field: &Field, text: &str) -> bool {
        let digits_only = matches!(field.kind.as_str(), "number" | "exp" | "exp_month" | "exp_year" | "csc");
        let expression = format!("globalThis.__bipPay.holds({}, {digits_only})", field.index);
        let wanted = if digits_only {
            text.chars().filter(char::is_ascii_digit).collect::<String>()
        } else {
            text.trim().to_lowercase()
        };
        matches!(self.cdp.evaluate(&field.session, field.context, &expression).await, Ok(Value::String(v)) if v == wanted)
    }

    /// The card typed into its fields: the kinds filled, in order. A postcode the page already holds is left alone.
    /// Before each field, `still` says whether the payment still holds the browser: else `Stopped`, nothing more typed
    /// (cancel_payment or « Suspendre tous les paiements » came while the page was reloaded or typed into).
    pub async fn fill(&mut self, fields: &[Field], card: &CardValues, still: Still<'_>) -> Result<Vec<String>, FillError> {
        // The page counts as the window in front (a browser on a screen nobody clicked can report no focus at all):
        // `focused` then tells exactly which frame and field the keyboard is in. Only for this connection.
        let mut sessions = vec![self.session.clone()];
        for field in fields {
            if !sessions.contains(&field.session) {
                sessions.push(field.session.clone());
            }
        }
        for session in &sessions {
            let _ = self.cdp.call("Emulation.setFocusEmulationEnabled", json!({"enabled": true}), Some(session)).await;
        }
        let mut filled = Vec::new();
        for field in fields {
            let Some(text) = card.text_for(field) else { continue };
            if field.kind == "postal" && !field.empty {
                continue;
            }
            if !still() {
                return Err(FillError::Stopped);
            }
            self.remember(field).await;
            let ok = if field.tag == "select" {
                let expression =
                    format!("globalThis.__bipPay.choose({}, {}, {})", field.index, card.exp_month, card.exp_year);
                self.cdp.evaluate(&field.session, field.context, &expression).await? == json!(true)
            } else {
                let typed = self.type_into(field, &text, still).await;
                if matches!(typed, Err(FillError::Focus)) {
                    self.typed.pop();   // nothing went into it
                }
                typed?
            };
            if ok {
                filled.push(field.kind.clone());
            }
        }
        Ok(filled)
    }

    /// The keyboard's focus is in `field` and its frame (`focused` in the card script).
    async fn has_focus(&mut self, field: &Field) -> bool {
        let expression = format!("globalThis.__bipPay.focused({})", field.index);
        matches!(self.cdp.evaluate(&field.session, field.context, &expression).await, Ok(Value::Bool(true)))
    }

    /// A field about to be typed into, kept in `typed` (its node asked to Chrome) before anything goes into it.
    async fn remember(&mut self, field: &Field) {
        let mut node = 0;
        if let Some(object) = self.object(field).await {
            let described = self.cdp.call("DOM.describeNode", json!({"objectId": object}), Some(&field.session)).await;
            node = described.ok().and_then(|d| d.get("node")?.get("backendNodeId")?.as_i64()).unwrap_or(0);
        }
        self.typed.push(Typed { frame: field.frame.clone(), node });
    }

    /// The fields the card was typed into (`typed`, kept by `fill`) emptied, selects back to their first option: a
    /// payment given up, or left unfinished. Exactly those, found again by their frame and node in whatever
    /// connection this is (fix review 11/11, R4: one field of each kind from any frame was emptied, not always the one
    /// typed into). A field whose node Chrome did not give: every card field of the page emptied instead. Gone fields
    /// (the page moved on) are left. How many were emptied.
    pub async fn clear(&mut self, typed: &[Typed]) -> Result<usize, FillError> {
        if typed.is_empty() {
            return Ok(0);
        }
        let mut cleared = 0;
        if typed.iter().any(|t| t.node == 0) {
            for field in self.found().await? {
                let set = format!("globalThis.__bipPay.set({}, '')", field.index);
                if field.tag != "select" && self.cdp.evaluate(&field.session, field.context, &set).await.is_ok() {
                    cleared += 1;
                }
            }
        }
        let frames = self.frames().await?;
        for field in typed.iter().filter(|t| t.node != 0) {
            // A frame is reported by its parent's session and, out of process, by its own: the one that reaches it.
            for seen in frames.iter().filter(|f| f.id == field.frame) {
                if self.empty_node(&seen.session, field).await {
                    cleared += 1;
                    break;
                }
            }
        }
        Ok(cleared)
    }

    /// The field `field` emptied through `session`, in a world of its frame: whether it was.
    async fn empty_node(&mut self, session: &str, field: &Typed) -> bool {
        let world = json!({"frameId": field.frame, "worldName": WORLD, "grantUniveralAccess": false});
        let Ok(created) = self.cdp.call("Page.createIsolatedWorld", world, Some(session)).await else { return false };
        let Some(context) = created.get("executionContextId").and_then(Value::as_i64) else { return false };
        let resolve = json!({"backendNodeId": field.node, "executionContextId": context});
        let Ok(resolved) = self.cdp.call("DOM.resolveNode", resolve, Some(session)).await else { return false };
        let Some(object) = resolved.get("object").and_then(|o| o.get("objectId")).and_then(Value::as_str) else {
            return false;
        };
        let empty = json!({"objectId": object, "functionDeclaration": EMPTY_FIELD, "returnByValue": true});
        self.cdp.call("Runtime.callFunctionOn", empty, Some(session)).await.is_ok()
    }

    /// The text of every frame of the page as Chrome rendered it (page_snapshot.rs: visual lines, what is really
    /// visible and everything laid out, never a form control's own text, read-only fields' values marked): where
    /// card_pay.rs reads the payment's total (page_total.rs). The page's own frames and the providers' (`rule`, every
    /// frame above one of these too) are read as such, each saying whether it is the provider's; any other site's only
    /// as text not shown. A frame process not read, the main frame not read, or a visible frame of real size not read
    /// (matched by its id) makes every text `truncated`: never « approved ».
    pub async fn page_texts(
        &mut self,
        rule: &Frames,
        card: Option<&crate::page_snapshot::CardSeen>,
    ) -> Result<Vec<crate::page_total::PageText>, FillError> {
        let main = self.main_frame().await?;
        let seen = self.frames().await?;
        let mut sessions: Vec<String> = Vec::new();
        for frame in &seen {
            if !sessions.contains(&frame.session) {
                sessions.push(frame.session.clone());
            }
        }
        let mut texts = Vec::new();
        let mut done: Vec<String> = Vec::new();
        let mut sure = true;
        // What Chrome rendered, one snapshot per frame process (page_snapshot.rs): every frame's document, from any
        // site (Relecture 5, e4): the page's own and the providers' as such; any other site's (a captcha, a wallet
        // button, a badge) as text not shown: a total in it above the approved amount blocks, it never supports.
        for session in sessions {
            let docs = match self.cdp.snapshot(&session, card).await {
                Ok(docs) => docs,
                Err(exc) => {
                    tracing::info!(exc = %exc, "card payment: a frame process's page not read, its total not read for sure");
                    sure = false;
                    continue;
                }
            };
            for doc in docs {
                if doc.frame.is_empty() || done.contains(&doc.frame) {
                    continue;
                }
                let url = if doc.url.is_empty() {
                    seen.iter().find(|f| f.id == doc.frame).map(|f| f.url.clone()).unwrap_or_default()
                } else {
                    doc.url.clone()
                };
                // the shop's own srcdoc / about:blank frames are read as the page they belong to (Relecture 6, f10)
                let own = |u: &str| rule.allows(u) || u.starts_with("about:");
                let allowed =
                    doc.frame == main || (own(&url) && ancestors_of(&doc.frame, &seen).iter().all(|a| own(a)));
                let host = origin_of(&url).map(|(_, h)| h).unwrap_or_default();
                let provider = allowed
                    && (provider_frame(&host).is_some()
                        || provider_page(&host).is_some()
                        || rule.test.iter().any(|t| at_or_below(&host, t)));
                done.push(doc.frame.clone());
                if doc.truncated {
                    tracing::info!(frame = %host, "card payment: a frame's text past the reader's cap, not read for sure");
                }
                let shown = if allowed { doc.shown } else { String::new() };
                if !doc.closed.is_empty() {
                    texts.push(crate::page_total::PageText { all: doc.closed, closed: true, ..Default::default() });
                }
                texts.push(crate::page_total::PageText { shown, all: doc.all, provider, truncated: doc.truncated, closed: false });
            }
        }
        // the page's own frame not read (a timeout, an exception): never sure (Relecture 6)
        if !done.contains(&main) {
            tracing::info!("card payment: the page's main frame not read, its total not read for sure");
            sure = false;
        }
        // every frame not read, matched by its id (Relecture 5, e1, e2): its owner's box in its parent's page; a visible
        // one of real size (≥ 120×40 px) makes the read not sure, a tiny one (a chat launcher) does not
        for frame in seen.iter().filter(|f| !done.contains(&f.id)) {
            let parent = frame.parent.as_deref().and_then(|p| seen.iter().find(|f| f.id == p));
            let session = parent.map_or(frame.session.clone(), |p| p.session.clone());
            let owner = self.cdp.call("DOM.getFrameOwner", json!({"frameId": frame.id}), Some(&session)).await;
            let Some(node) = owner.ok().and_then(|o| o.get("backendNodeId").and_then(Value::as_i64)) else {
                tracing::info!("card payment: a frame not read and not placed, its total not read for sure");
                sure = false;
                continue;
            };
            let model = self.cdp.call("DOM.getBoxModel", json!({"backendNodeId": node}), Some(&session)).await;
            let size = model.ok().and_then(|m| {
                let model = m.get("model")?;
                Some((model.get("width")?.as_f64()?, model.get("height")?.as_f64()?))
            });
            if size.is_some_and(|(w, h)| w >= 120.0 && h >= 40.0) {
                tracing::info!(width = ?size.map(|s| s.0), height = ?size.map(|s| s.1),
                               "card payment: a visible frame of the page not read, its total not read for sure");
                sure = false;
            }
        }
        if !sure {
            for text in &mut texts {
                text.truncated = true;
            }
        }
        Ok(texts)
    }

    /// An isolated world in the page's main frame, with the script loaded.
    async fn main_world(&mut self) -> Result<i64, FillError> {
        let session = self.session.clone();
        let tree = self.cdp.call("Page.getFrameTree", json!({}), Some(&session)).await?;
        let frame = tree
            .get("frameTree")
            .and_then(|t| t.get("frame"))
            .and_then(|f| f.get("id"))
            .and_then(Value::as_str)
            .ok_or_else(|| protocol("no main frame"))?
            .to_string();
        let world = json!({"frameId": frame, "worldName": WORLD, "grantUniveralAccess": false});
        let created = self.cdp.call("Page.createIsolatedWorld", world, Some(&session)).await?;
        let context = created.get("executionContextId").and_then(Value::as_i64).ok_or_else(|| protocol("no world"))?;
        self.cdp.evaluate(&session, context, SCRIPT).await?;
        Ok(context)
    }

    /// The card form's pay button (the one showing `wanted`, else a « pay » button, the amount helping), found but not
    /// pressed yet (`press`): its text as the bridge's own world read it in the page under the hold (audit 17/11, 2.2:
    /// what the payment's amount is checked against), or None when there is no such button. Only a button of the form
    /// that holds the card's fields (`rule`: those it was typed into), or around the frame holding them, else the
    /// provider frame's own pay button; never a link, nor a button elsewhere on the page (fix review 11/11, B2: any
    /// button or link could be pressed by its text, « Aide », and a link took the tab to a new document with the card
    /// still typed in the one before).
    pub async fn find_pay(
        &mut self,
        wanted: &str,
        amount_digits: &str,
        rule: &Frames,
    ) -> Result<Option<PayButton>, FillError> {
        let card = pick(&self.found().await?, Some(rule));
        let main = self.main_frame().await?;
        let context = self.main_world().await?;
        let session = self.session.clone();
        self.cdp.evaluate(&session, context, "globalThis.__bipPay.detect()").await?; // the page's own card fields
        // The frames holding the card's fields, by their owner element in the page (an iframe, around which the form is).
        let mut frames: Vec<&str> = card.iter().filter(|f| f.frame != main).map(|f| f.frame.as_str()).collect();
        frames.dedup();
        for frame in frames {
            let Ok(owner) = self.cdp.call("DOM.getFrameOwner", json!({"frameId": frame}), Some(&session)).await else {
                continue;
            };
            let Some(node) = owner.get("backendNodeId").and_then(Value::as_i64) else { continue };
            let resolve = json!({"backendNodeId": node, "executionContextId": context});
            let Ok(resolved) = self.cdp.call("DOM.resolveNode", resolve, Some(&session)).await else { continue };
            let Some(object) = resolved.get("object").and_then(|o| o.get("objectId")).and_then(Value::as_str) else {
                continue;
            };
            let mark = json!({"objectId": object, "functionDeclaration": ANCHOR, "returnByValue": true});
            let _ = self.cdp.call("Runtime.callFunctionOn", mark, Some(&session)).await;
        }
        let find = format!(
            "globalThis.__bipPay.findButton({}, {})",
            serde_json::to_string(wanted).unwrap_or_default(),
            serde_json::to_string(amount_digits).unwrap_or_default()
        );
        if let Value::String(text) = self.cdp.evaluate(&session, context, &find).await? {
            let others = self.other_texts(&session, context).await;
            return Ok(Some(PayButton { text, others, session, context }));
        }
        // A provider whose pay button is in its own frame, with the card's number (its world found the fields).
        for field in card.iter().filter(|f| f.kind == "number" && f.frame != main) {
            if let Ok(Value::String(text)) = self.cdp.evaluate(&field.session, field.context, &find).await {
                let others = self.other_texts(&field.session, field.context).await;
                return Ok(Some(PayButton { text, others, session: field.session.clone(), context: field.context }));
            }
        }
        Ok(None)
    }

    /// The texts of the other controls of the pay button's form (`findButton` just ran in that world): none when they
    /// can't be read.
    async fn other_texts(&mut self, session: &str, context: i64) -> Vec<String> {
        match self.cdp.evaluate(session, context, "globalThis.__bipPay.otherTexts()").await {
            Ok(Value::Array(texts)) => texts.iter().filter_map(Value::as_str).map(str::to_string).collect(),
            _ => Vec::new(),
        }
    }

    /// The pay button `find_pay` found, pressed (in the world that found it).
    pub async fn press(&mut self, button: &PayButton) -> Result<(), FillError> {
        self.cdp.evaluate(&button.session, button.context, "globalThis.__bipPay.clickButton()").await.map(|_| ())
    }

    /// The tab sent to `url` (a payment handed over to the person, card_pay.rs: its checkout page again, a new
    /// document with nothing typed in it), waited for until it shows that address (5 s at most).
    pub async fn go_to(&mut self, url: &str) -> Result<(), FillError> {
        let session = self.session.clone();
        self.cdp.call("Page.navigate", json!({"url": url}), Some(&session)).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if self.url().await.is_ok_and(|u| u == url) {
                return Ok(());
            }
            self.cdp.drain(POLL).await?;
        }
        Ok(())
    }

    /// The bank asks the person to confirm (3-D Secure): a frame of an authentication server, or the page says so.
    pub async fn bank_asks(&mut self) -> bool {
        let frames = self.frames().await.unwrap_or_default();
        let bank = regex::Regex::new(
            r"(?i)3ds|threeds|/acs|acs\.|challenge|authenticat|securecode|verifiedbyvisa|cardinalcommerce|3dsecure|3d-secure",
        )
        .ok();
        if frames.iter().any(|f| bank.as_ref().is_some_and(|b| b.is_match(&f.url))) {
            return true;
        }
        let Ok(context) = self.main_world().await else { return false };
        let session = self.session.clone();
        matches!(self.cdp.evaluate(&session, context, "globalThis.__bipPay.bankAsks()").await, Ok(Value::Bool(true)))
    }

    /// `text` typed into `field`, as a person would: only once the keyboard's focus is verified to be in that field
    /// and its frame (focused, else focused again once, else `Focus` and nothing typed): `Input.insertText` types into
    /// whatever has the focus, a dialog that traps it or a chat widget's box in another frame (fix review 11/11, R6).
    async fn type_into(&mut self, field: &Field, text: &str, still: Still<'_>) -> Result<bool, FillError> {
        let prepare = format!("globalThis.__bipPay.prepare({})", field.index);
        let object = self.object(field).await;
        let mut focused = false;
        for _ in 0..2 {
            self.cdp.evaluate(&field.session, field.context, &prepare).await?;
            if let Some(object) = &object {
                let _ = self.cdp.call("DOM.focus", json!({"objectId": object}), Some(&field.session)).await;
            }
            if self.has_focus(field).await {
                focused = true;
                break;
            }
        }
        if !focused {
            return Err(FillError::Focus);
        }
        if !still() {
            return Err(FillError::Stopped);
        }
        // Typed where the field lives (an out-of-process frame has its own input), else through the page (whose
        // focused frame is the field's, just verified).
        let typed = self.cdp.call("Input.insertText", json!({"text": text}), Some(&field.session)).await;
        if typed.is_err() && field.session != self.session {
            let page = self.session.clone();
            let _ = self.cdp.call("Input.insertText", json!({"text": text}), Some(&page)).await;
        }
        let mut ok = self.holds(field, text).await;
        if !ok {
            if let Some(object) = &object {
                let set = json!({
                    "objectId": object,
                    "functionDeclaration": "function (value) { const p = globalThis.__bipPay; return p.set(p.els.indexOf(this), value); }",
                    "arguments": [{"value": text}],
                    "returnByValue": true,
                });
                let _ = self.cdp.call("Runtime.callFunctionOn", set, Some(&field.session)).await;
                ok = self.holds(field, text).await;
            }
        }
        let blur = format!("globalThis.__bipPay.blur({})", field.index);
        let _ = self.cdp.evaluate(&field.session, field.context, &blur).await;
        Ok(ok)
    }
}

/// `https://host[:port]/…` → (scheme, host); None for anything that is not a web page.
pub fn origin_of(url: &str) -> Option<(String, String)> {
    let parsed = url::Url::parse(url).ok()?;
    let scheme = parsed.scheme().to_string();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let host = parsed.host_str()?.trim_end_matches('.').to_lowercase();
    Some((scheme, host))
}

/// A page a card may be typed into: https, or plain http on this machine's own names (a test page; `*.localhost`
/// is this machine too for Chrome).
pub fn secure(scheme: &str, host: &str) -> bool {
    scheme == "https" || matches!(host, "127.0.0.1" | "[::1]") || is_loopback_name(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review of 21/12, point 1: another site's frame ends in its own session, never here: not waited for.
    #[test]
    fn only_the_pages_own_loading_is_waited_for() {
        let asks = |kind: &str, frame: &str, url: &str| json!({"type": kind, "frameId": frame, "request": {"url": url}});
        let mut r = Loading { main: Some(("MAIN".into(), frame_site("https://www.resto-essai.fr/"))), ..Loading::default() };
        assert_eq!(r.waits_for(&asks("Document", "MAIN", "https://resto-essai.fr/menu")), Some(true));
        assert_eq!(r.waits_for(&asks("Document", "F1", "https://widget.example/book")), None);
        assert_eq!(r.waits_for(&asks("Document", "F1", "http://resto-essai.fr/map")), None, "http is another site");
        assert_eq!(r.waits_for(&asks("Document", "F1", "https://book.resto-essai.fr/")), Some(false), "for a moment only");
        assert_eq!(r.waits_for(&asks("Document", "F1", "data:text/html,x")), None);
        assert_eq!(r.waits_for(&asks("XHR", "MAIN", "https://api.example/")), Some(false));
        assert_eq!(r.waits_for(&asks("Image", "MAIN", "https://resto-essai.fr/a.png")), None);
        // the page left for another site: its own frames are that site's now
        assert_eq!(r.waits_for(&asks("Document", "MAIN", "https://widget.example/")), Some(true));
        assert_eq!(r.waits_for(&asks("Document", "F2", "https://widget.example/book")), Some(false));
        // Chrome didn't say which frame is the page's: every document is waited for, as before
        assert_eq!(Loading::default().waits_for(&asks("Document", "F1", "https://widget.example/")), Some(true));
    }

    /// Chrome 157 lists its address bar's suggestion popup as a page; closed, it comes back at once (its image, 13/11):
    /// `fresh` waited for it to close (« another tab would not close ») and every payment was handed over, nothing
    /// typed. Those addresses are then asked for their window (`tab_targets`; a real tab on one is closed, the
    /// black-box test_card_payments_chrome.py).
    #[test]
    fn chromes_own_ui_is_no_tab_to_close_or_blank() {
        let targets = json!({"targetInfos": [
            {"targetId": "POPUP", "type": "page", "url": "chrome://omnibox-popup.top-chrome/"},
            {"targetId": "SIDE", "type": "page", "url": "chrome-untrusted://read-anything-side-panel.top-chrome/"},
            {"targetId": "SW", "type": "service_worker", "url": "https://shop.example/sw.js"},
            {"targetId": "PAY", "type": "page", "url": "https://shop.example/checkout"},
            {"targetId": "FRAME", "type": "iframe", "url": "https://js.stripe.com/v3/"},
            {"targetId": "OTHER", "type": "page", "url": "https://shop.example/cart"},
            {"targetId": "NEW", "type": "page", "url": "chrome://newtab/"}
        ]});
        let pages = page_targets(&targets);
        let ids = |ui: bool| pages.iter().filter(|(_, u)| *u == ui).map(|(id, _)| id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids(false), ["PAY", "OTHER", "NEW"]);
        assert_eq!(ids(true), ["POPUP", "SIDE"]);
        assert!(page_targets(&json!({})).is_empty());
    }

    fn field(kind: &str, fmt: &str) -> Field {
        Field {
            session: "s".into(),
            context: 1,
            frame: String::new(),
            frame_url: String::new(),
            index: 0,
            kind: kind.into(),
            tag: "input".into(),
            fmt: fmt.into(),
            empty: true,
            ancestors: Vec::new(),
        }
    }

    #[test]
    fn each_field_gets_its_text() {
        let card = CardValues {
            number: "4242424242424242".into(),
            exp_month: 3,
            exp_year: 2030,
            csc: "123".into(),
            name: "Alex  Martin Dupont".into(),
            postal_code: String::new(),
        };
        assert_eq!(card.text_for(&field("exp", "MM/YY")).as_deref(), Some("03/30"));
        assert_eq!(card.text_for(&field("exp", "MM/YYYY")).as_deref(), Some("03/2030"));
        assert_eq!(card.text_for(&field("exp", "MMYY")).as_deref(), Some("0330"));
        assert_eq!(card.text_for(&field("exp_year", "YY")).as_deref(), Some("30"));
        assert_eq!(card.text_for(&field("exp_year", "YYYY")).as_deref(), Some("2030"));
        assert_eq!(card.text_for(&field("given_name", "")).as_deref(), Some("Alex"));
        assert_eq!(card.text_for(&field("family_name", "")).as_deref(), Some("Martin Dupont"));
        assert_eq!(card.text_for(&field("postal", "")), None);
    }

    fn in_frame(kind: &str, frame_url: &str) -> Field {
        Field { frame_url: frame_url.into(), ..field(kind, "") }
    }

    #[test]
    fn a_card_goes_only_to_the_page_s_own_frames_and_known_providers() {
        let shop = Frames::new("https://www.shop.example/checkout?step=pay");
        assert!(shop.allows("https://www.shop.example/checkout"));
        assert!(shop.allows("https://pay.shop.example/frame")); // below the page's own site, `www.` aside
        assert!(shop.allows("https://js.stripe.com/v3/elements-inner-card.html"));
        assert!(shop.allows("https://checkoutshopper-live.adyen.com/checkoutshopper/securedfields/x.html"));
        assert!(shop.allows("https://payment.cawl-solutions.fr/hostedtokenization/x")); // CAWL (Worldline)
        assert!(shop.allows("https://static.payzen.eu/static/js/krypton-client/V4.0/x.html"));
        assert!(!shop.allows("https://js.psp.example/f")); // a provider nobody knows
        assert!(!shop.allows("https://evil-stripe.com/f") && !shop.allows("https://stripe.com.evil.example/f"));
        assert!(!shop.allows("http://js.stripe.com/f")); // no https
        for no_address in ["about:blank", "about:srcdoc", "data:text/html,<input>", "blob:https://www.shop.example/1"] {
            assert!(!shop.allows(no_address), "{no_address}");
        }
        // Strict (card-guards, 14/11): another of the card's sites is no frame for the card, nor a test host.
        assert!(!Frames::new("https://tickets.example/pay").allows("https://secure.pay-tickets.example/card"));
        assert!(!Frames::new("http://127.0.0.1:8123/elements.html").allows("http://localhost:9000/provider.html"));
        // A test page on this machine: its own host, and a test provider of the bridge's settings.
        let mut local = Frames::new("http://127.0.0.1:8123/elements.html");
        local.test = vec!["psp.localhost".into()];
        assert!(local.allows("http://127.0.0.1:8123/x") && local.allows("http://psp.localhost:9000/provider.html"));
        assert!(!local.allows("http://localhost:9000/provider.html"));
        // a provider's frame counts only when every frame above it is allowed too (not inside an ad's frame)
        let inside = |ancestors: &[&str]| Field {
            frame_url: "https://js.stripe.com/v3/card".into(),
            ancestors: ancestors.iter().map(|a| a.to_string()).collect(),
            ..field("number", "")
        };
        assert!(shop.allows_field(&inside(&["https://www.shop.example/checkout"])));
        assert!(shop.allows_field(&inside(&["https://pay.shop.example/f", "https://www.shop.example/checkout"])));
        assert!(!shop.allows_field(&inside(&["https://ads.example/slot", "https://www.shop.example/checkout"])));
        assert!(!shop.allows_field(&inside(&[UNKNOWN_FRAME])));
    }

    #[test]
    fn only_loopback_names_are_ever_test_providers() {
        let mut config = crate::config::Config::with_key("k");
        config.test_payment_providers = vec!["psp.localhost".into(), "localhost".into(), "js.psp.example".into(),
                                             "localhost.example".into()];
        assert_eq!(test_providers(&config), vec!["psp.localhost".to_string(), "localhost".to_string()]);
    }

    #[test]
    fn a_frame_s_ancestors_are_read_from_every_session() {
        let seen = |session: &str, id: &str, url: &str, parent: Option<&str>| FrameSeen {
            session: session.into(),
            id: id.into(),
            url: url.into(),
            parent: parent.map(str::to_string),
        };
        let frames = vec![
            seen("page", "main", "https://shop.example/pay", None),
            seen("page", "wrap", "https://shop.example/wrap", Some("main")),
            seen("psp", "card", "https://js.stripe.com/v3/card", Some("wrap")), // out of process, its parentId
            seen("ads", "ad", "https://ads.example/x", Some("gone")),            // its parent never reported
        ];
        assert!(ancestors_of("main", &frames).is_empty());
        assert_eq!(ancestors_of("card", &frames), vec!["https://shop.example/wrap", "https://shop.example/pay"]);
        assert_eq!(ancestors_of("ad", &frames), vec![UNKNOWN_FRAME.to_string()]);
        // a tree: children under their frame, an out-of-process root under the frame Chrome names
        let mut out = Vec::new();
        let tree = json!({"frame": {"id": "main", "url": "u0"}, "childFrames": [{"frame": {"id": "a", "url": "u1"}}]});
        frames_of(&tree, None, None, &mut out);
        let root = json!({"frame": {"id": "c", "url": "u2", "parentId": "a"}});
        frames_of(&root, None, Some("ignored"), &mut out);
        let attached = json!({"frame": {"id": "d", "url": "u3"}});
        frames_of(&attached, None, Some("a"), &mut out);
        assert_eq!(out, vec![
            ("main".to_string(), "u0".to_string(), None),
            ("a".into(), "u1".into(), Some("main".into())),
            ("c".into(), "u2".into(), Some("a".into())),
            ("d".into(), "u3".into(), Some("a".into())),
        ]);
    }

    fn visits(list: &[(&str, &str)]) -> Vec<Visit> {
        list.iter().map(|(u, t)| Visit { url: u.to_string(), transition: t.to_string() }).collect()
    }

    #[test]
    fn a_providers_payment_page_counts_only_when_the_shop_sent_the_tab_there() {
        let sites = vec!["pharmaciedesdrakkars.com".to_string()];
        let cawl = "https://payment.cawl-solutions.fr/hostedcheckout/PaymentMethods/Selection/e61340e5";
        // the shop's payment step posts its form (or sends the tab) to CAWL's page, which then shows the card's form
        let sent = visits(&[
            ("https://www.pharmaciedesdrakkars.com/mon-panier", "typed"),
            ("https://www.pharmaciedesdrakkars.com/commande/paiement", "link"),
            (cawl, "form_submit"),
            ("https://payment.cawl-solutions.fr/hostedcheckout/PaymentMethods/Card/e61340e5", "link"),
        ]);
        assert_eq!(reached_from(&sent, 3, &sites, &[]).as_deref(), Some("www.pharmaciedesdrakkars.com"));
        assert_eq!(reached_from(&sent, 2, &sites, &[]).as_deref(), Some("www.pharmaciedesdrakkars.com"));
        // any site for a card without sites, but always a shop's page right before
        assert_eq!(reached_from(&sent, 2, &[], &[]).as_deref(), Some("www.pharmaciedesdrakkars.com"));
        // another shop sent it there: not this card's site
        assert_eq!(reached_from(&sent, 2, &["shop.example".to_string()], &[]), None);
        // the agent's navigate (typed), a reload, a new tab with nothing before, a page that is no provider's
        for (list, at) in [
            (vec![("https://www.pharmaciedesdrakkars.com/commande/paiement", "link"), (cawl, "typed")], 1),
            (vec![("https://www.pharmaciedesdrakkars.com/commande/paiement", "link"), (cawl, "reload")], 1),
            (vec![(cawl, "link")], 0),
            (vec![("https://www.pharmaciedesdrakkars.com/commande", "link"), ("https://pay.evil.example/c", "link")], 1),
            (vec![("http://www.pharmaciedesdrakkars.com/commande", "link"), (cawl, "link")], 1), // no https before
            (vec![("https://www.pharmaciedesdrakkars.com/commande", "link"), (cawl, "link"),
                  ("https://payment.cawl-solutions.fr/hostedcheckout/x", "typed")], 2),
        ] {
            assert_eq!(reached_from(&visits(&list), at, &sites, &[]), None, "{list:?}");
        }
        // CAWL's page sent on to another provider's: the shop is not right before it
        let chained = visits(&[
            ("https://www.pharmaciedesdrakkars.com/commande", "link"),
            (cawl, "link"),
            ("https://secure.payzen.eu/vads-payment/", "link"),
        ]);
        assert_eq!(reached_from(&chained, 2, &sites, &[]), None);
        // a test provider (bridge.toml, loopback names only)
        let local = visits(&[("http://127.0.0.1:8123/cart.html", "typed"), ("http://psp.localhost:9000/pay", "form_submit")]);
        assert_eq!(reached_from(&local, 1, &["127.0.0.1".into()], &["psp.localhost".into()]).as_deref(), Some("127.0.0.1"));
        assert_eq!(reached_from(&local, 1, &["127.0.0.1".into()], &[]), None);
        assert_eq!(provider_page("payment.cawl-solutions.fr").map(|p| p.name), Some("CAWL"));
        assert_eq!(provider_page("payment.direct.worldline-solutions.com").map(|p| p.name), Some("Worldline"));
        assert!(provider_page("js.stripe.com").is_none() && provider_page("shop.example").is_none());
        assert!(provider_hosts().contains(&"cawl-solutions.fr") && provider_hosts().contains(&"js.stripe.com"));
    }

    #[test]
    fn one_field_of_each_kind_from_the_frames_allowed() {
        let rule = Frames::new("https://shop.example/pay");
        let found = vec![
            in_frame("number", "https://js.psp.example/f"), // a frame of a site nobody knows, found first
            in_frame("name", "https://shop.example/pay"),
            in_frame("number", "https://js.stripe.com/v3/card"),
            in_frame("csc", "https://js.psp.example/f"),
            in_frame("name", "https://js.stripe.com/v3/card"),
        ];
        let kept: Vec<(String, String)> =
            pick(&found, Some(&rule)).into_iter().map(|f| (f.kind, f.frame_url)).collect();
        assert_eq!(
            kept,
            vec![
                ("name".to_string(), "https://shop.example/pay".to_string()),
                ("number".to_string(), "https://js.stripe.com/v3/card".to_string())
            ]
        );
        // Without a rule (to empty the fields): every frame, the first of each kind.
        let all: Vec<String> = pick(&found, None).into_iter().map(|f| f.frame_url).collect();
        assert_eq!(all, vec!["https://js.psp.example/f", "https://shop.example/pay", "https://js.psp.example/f"]);
    }

    #[test]
    fn pages_cards_may_be_typed_into() {
        assert_eq!(origin_of("https://WWW.Shop.example:8443/pay?x"), Some(("https".into(), "www.shop.example".into())));
        assert_eq!(origin_of("chrome://newtab"), None);
        assert!(secure("https", "shop.example"));
        assert!(!secure("http", "shop.example"));
        assert!(secure("http", "127.0.0.1"));
    }
}
