// Status lines and response bodies are part of the client protocol.
pub const NOT_CONNECTOR: &str = "Site not approved for this connector - your person approves its sites with it";
pub const NOT_OPEN: &str = "Site not allowed - only package registries without your own access";
pub const NOT_HTTPS: &str = "Only HTTPS sites are reachable (https://, port 443)";
pub const PRIVATE: &str = "Private address not allowed";
pub const BLOCKED: &str = "Site refused on this service (piracy or torrent tracker)";
pub const DOWNLOADS: &str = "Download limit for today reached - retry tomorrow, or ask your person";
pub const PHONE_PAUSED: &str =
    "Phone exit paused - this site goes through your person's phone, which is not relaying now";
pub const PHONE_REFUSED: &str = "Site refused by the phone exit";
pub const PHONE_FAILED: &str = "Bad Gateway (the phone could not reach the site)";
pub const CONNECTIONS: &str = "Too many new connections - wait a minute";
pub const UNKNOWN_BROWSER: &str = "Unknown browser";
pub const UNKNOWN_SANDBOX: &str = "Sandbox not recognised yet - retry in a moment";
pub const BOT_CHECK: &str = "Bot check refused - it is your person's to pass: stop, no retry, tell them";
pub const SOLVER: &str = "Captcha-solving service refused on BipAgents";
pub const REGISTRY_HOUR: &str = "Package registries paused - too much was sent to them, retry within the hour";
pub const REGISTRY_DAY: &str = "Package registries paused - too much was sent to them today, retry tomorrow";
pub const TOO_MANY_OPEN: &str = "Too many connections open at once - close some, then retry";
pub const DANGER: &str =
    "Site refused - it is on a public list of phishing or scam sites: nothing was sent, tell your person";
pub const SUSPECT_NAME: &str =
    "Site name refused - it looks like data encoded into a name: nothing was sent, tell your person";

pub fn body(reason: &str) -> Option<&'static str> {
    Some(match reason {
        REGISTRY_HOUR => "What your programs send to the package registries is limited per hour and per day, and the hour's limit was reached: installs wait until it clears, within the hour. Tell your person if it blocks their work.",
        REGISTRY_DAY => "What your programs send to the package registries is limited per hour and per day, and today's limit was reached: installs wait until tomorrow (midnight UTC). Tell your person if it blocks their work.",
        DANGER => "This site is on a public list of phishing, scam or ransomware sites: nothing was sent to it. Tell your person in one plain sentence what you did not send, to which site and why; don't reach it another way.",
        SUSPECT_NAME => "This name carries a long encoded block, the shape of data smuggled out through names: nothing was sent. Tell your person in one plain sentence what you did not send and why; don't retry another way.",
        TOO_MANY_OPEN => "Your programs hold too many connections to the proxy open at once: close some, then retry.",
        BOT_CHECK => "This host serves bot checks (a captcha, « verify you are human »). Your programs never reach it: a check is your person's to pass, in your browser (« Prendre la main »). Don't try again and don't go round it (no other proxy, identity, headless browser or captcha service): tell them in one short sentence.",
        SOLVER => "Captcha-solving services are never used on BipAgents. If a captcha blocks you, tell your person: they can take over your browser (« Prendre la main »).",
        UNKNOWN_SANDBOX => "Your sandbox has just started and is not recognised yet: only the package registries are reachable until it is. Retry in a moment; no proxy settings or credentials are needed.",
        NOT_CONNECTOR => "This connector may only reach the sites your person approved with it.",
        NOT_OPEN => "Only the package registries can be reached without your own access.",
        NOT_HTTPS => "Your programs reach sites over HTTPS only.",
        PRIVATE => "Addresses of this machine and its networks are never reachable.",
        BLOCKED => "Known piracy and torrent tracker sites are refused on BipAgents' servers.",
        DOWNLOADS => "Your downloads for today reached this server's daily limit. Tell your person.",
        CONNECTIONS => "Too many new connections in a minute: wait a moment, then go on more slowly.",
        PHONE_PAUSED => "Your person set this site to go through their phone. Ask them to start the relay, then retry.",
        PHONE_REFUSED => "The phone exit refused this site or address.",
        _ => return None,
    })
}
