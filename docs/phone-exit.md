# The phone exit: protocol v1

An agent's HTTPS connections to a few sites leave through its person's phone instead of the place's datacenter
address, for sites that refuse servers (ameli: Cloudflare; leboncoin: DataDome). No VPN and no Tailscale: the phone
opens **one outbound WebSocket** to its bridge, and the site's TCP streams are multiplexed over it. TLS stays end to
end between the agent's Chrome and the site; the bridge and the phone only copy bytes and read the ClientHello's
server name.

This document is the contract between the bridge (`bridge-rs/src/phone_exit.rs`, owner of the protocol) and the two
clients (Android `io.github.bipagents.phoneexit`, iOS on branch `phone-exit-ios`). **Version 1.** A change to
anything below is a protocol change: it is said in the branch's report and mirrored by both apps.

```text
agent's Chrome ─CONNECT─▶ bipagents-egress ─(unix socket « EXIT host 443 agent »)─▶ hub (bridge)
                                                     ─(WebSocket frames)─▶ phone ─TCP─▶ site
```

## 1. Product rules (what the protocol enforces)

1. **Direct by default.** A site goes through the phone only after a refusal: the agent's browser lands on a
   challenge/403/block page (the bridge detects it and asks), or the agent calls `ask_phone_exit`. The person then
   gets a card « Passer par mon téléphone pour <site> ? » with **once** / **no** (1.2, Alex 30/11: no « Toujours »
   on the card, as every card; « Toujours » for a site is set in Settings).
2. **Per site, in Settings.** A site the person set to « Toujours » goes through the phone whenever an agent of theirs
   opens it; « Jamais » never asks again. Anything else asks (a card) after a refusal.
3. **Never a silent fallback.** A site routed to the phone never leaves from the datacenter instead. No phone: the
   stream is refused with its reason (`paused`, `not_allowed`, `wifi_only`…), and the agent is told that reason (§7), so
   it never says « the site blocks servers » wrongly.
4. **Only the agent's owner.** Never for a shared agent, a family/household agent, a project agent, or an agent linked
   with another household (`vault::others_facing`): the tool is not offered, the card is never made, the hub refuses
   (`not_allowed`).
5. **Visible and stoppable.** A foreground notification (Android) or the « Relais » screen (iOS) shows the site and
   the MB while it relays, with « Arrêter ». Stopping on the phone, in the app's Settings, or from the bridge
   (`DELETE /v1/exit/session`) ends it at once.
6. **Guardrails kept.** No CAPTCHA solving (a CAPTCHA goes to the person: « Prendre la main »), the idle stop and an
   internal time limit per session, human pace (a fixed limit of new streams per minute), the agent's loop brake, no
   mass scraping, no IP rotation, never for anyone else. **No data cap** (Alex, 6/11: « trop compliqué »): the MB are
   shown live and in the journal instead.

## 2. Sessions

A **session** is what a person accepted: one agent, one or more sites, its limits. It is *not* a WebSocket: the phone
may reconnect (network change, app restart) and the session goes on with the same counters.

| State | Meaning | Streams |
|---|---|---|
| `accepted` | The person said yes; no phone carries it yet | refused `not_started` (after `start_wait_seconds`) |
| `active` | A tunnel carries it (listed in the phone's `HELLO`/`SESSIONS`, not paused) | opened through the phone |
| `paused` | It was active; the tunnel is gone, or the phone said `PAUSE` (Wi-Fi only on 4G, the app put away, person's pause) | refused `paused` (`wifi_only` when that is why) |
| `ended` | Over, with a reason (below); it is in the journal | refused with the end reason for 10 min, then `not_allowed`; after `idle` at once as if never asked (a « Toujours » site gets its restart card, any other `not_allowed`: ask again) |

A card refused (« Non ») makes no session. A session **no phone came to carry** (or came back to, with no pause of its
own) within `start_wait_seconds` asks again: `ask_phone_exit` and the browser's `ASK` make a card as after a refusal,
its « Oui » is a new session (the old one ends `replaced`) that starts the phone in one tap, and `STATE` no longer says
« LIVE » for it (27/12, Alex's Android: nothing on the phone could start it again).
The phone comes by itself meanwhile: the card goes with no answer kept, and the agent that asked goes on.

**End reasons** (`ended`, also `BYE`/`END` payloads): `user_stop` (Arrêter on the phone, Settings, or the bridge's
kill switch), `expired` (the internal time limit), `idle` (no stream for `idle_minutes`), `off` (the person
switched « Autoriser » off, or the place switched the feature off), `replaced` (a newer session for the same agent and
sites); `task_done` is no longer used: since 02/12 the agent never ends a session (Alex's iPhone: `done` said right
after the first page ended it, « Bip a fini » on the relay screen, the next page refused).

**Limits, per session** (none is a setting of the person; counted by the bridge across reconnects):

| Limit | Value | Where |
|---|---|---|
| Idle | 10 min without any stream open → `idle`, never while its agent works (a turn, a background task the run hub follows: its browser restarting mid-task is no idleness, 04/12); counted from that work's end | bridge.toml `idle_minutes` |
| Time | 2 h from acceptance → `expired` (generous, a brake for a forgotten session) | bridge.toml `max_minutes` |
| New streams | 120 per minute per tunnel (refused `rate` beyond) | bridge.toml `connections_per_minute` |

**No data cap.** The MB a session carried (`used_bytes` = up + down) are shown live in the notification and in the
journal. The person's only network setting is « Seulement en Wi-Fi » (off by default): on mobile data the phone sends
`PAUSE {"why":"wifi_only"}` and refuses opens with `wifi_only`.

## 3. Routing

- A **site** is a registrable domain (`ameli.fr`, `impots.gouv.fr`): the site itself and all its subdomains.
- The bridge writes, per agent, the sites routed to the phone into the proxy's policy file (`agents.<a>.phone`):
  the sites of the agent's live sessions (`accepted`, `active`, `paused`) and the sites set to « Toujours ».
- **Minimal route** (on by default, a switch per site and a global one): static-asset hosts of a routed site go
  direct, the page and its API go through the phone. Static = the first label under the site is one of `assets`,
  `static`, `statics`, `cdn`, `img`, `images`, `image`, `media`, `medias`, `fonts`, `font`, `css`, `js`, `pics`,
  `photos`, `thumbs`, `video`, `videos` (e.g. `assets.doctolib.fr`, `img.leboncoin.fr`). The apex and `www` never.
  Turn it off for a site that compares addresses between its page and its assets.
- Hosts of other domains (a CDN of another name, `challenges.cloudflare.com`) go direct.
- The phone's DNS decides (the bridge sends the **name**, never an address). A home ad-blocking DNS answering
  `0.0.0.0` makes the phone refuse that tracker (`private`): wanted, the agent sees the web « as at home ».

## 4. HTTP API (bridge key, under `/v1`)

All JSON. `site` values are registrable domains; the bridge normalizes what it is given (`https://www.ameli.fr/x` →
`ameli.fr`).

| Route | Body | Answer |
|---|---|---|
| `GET /v1/exit` | — | `Overview` |
| `PUT /v1/exit/settings` | any of `{"allowed": bool, "wifi_only": bool, "minimal_route": bool}` | `Overview` |
| `PUT /v1/exit/sites/{site}` | `{"mode": "always"\|"never"\|"ask", "minimal": bool?}` | `Overview` |
| `DELETE /v1/exit/sites/{site}` | — | `Overview` (the site asks again) |
| `GET /v1/exit/sessions[?agent=&site=&card=]` | — | `{"sessions": [Session]}`: the live ones (`accepted`, `active`, `paused`). A card answered through `/v1/approve` (or the card's own screen) has its `accepted` session listed at once; `site` may be a host or URL (the session covers it), `card` the card's run id (`bip-exit-<id>`) |
| `POST /v1/exit/sessions` | `{"agent": id, "sites": [site]}` | `{"session": Session}`: the person starts one from the app |
| `DELETE /v1/exit/sessions/{id}` | — | `{"stopped": bool}` (`user_stop`) |
| `DELETE /v1/exit/session` | — | `{"stopped": bool}`: the kill switch, every session ends `user_stop` and the tunnel gets `BYE` |
| `GET /v1/exit/session` | — | the tunnel's state (phase 0 shape, plus `sessions`) |
| `GET /v1/exit/journal?limit=50` | — | `{"sessions": [Session]}`: ended ones, newest first (at most 200 kept) |
| `POST /v1/approve` | `{"agent", "run_id": "bip-exit-<id>", "choice": "once"\|"deny", "request_id": "<id>"}` (an older app's `always`: a plain `once`, no site kept) | `{"ok": true, "choice", "exit": {"session": Session, "tunnel": "/v1/exit/tunnel"}}`; `exit` absent on `deny` |
| `GET /v1/exit/tunnel` | WebSocket (§5) | — |

`Overview`:

```json
{"enabled": true,               // the feature exists on this place ([phone_exit] enabled)
 "settings": {"allowed": true, "wifi_only": false, "minimal_route": true},
 "sites": [{"site": "ameli.fr", "mode": "always", "minimal": true, "at": 1730000000.0}],
 "sessions": [Session], "tunnel": {"connected": true, "device": "…", "network": "wifi"}}
```

`Session`:

```json
{"id": "Xk3…", "agent": "vie", "sites": ["ameli.fr"], "state": "active",
 "max_minutes": 120, "wifi_only": false, "minimal": true,
 "up": 120034, "down": 3412991, "used_bytes": 3533025, "streams": 14,
 "hosts": {"www.ameli.fr": 3120044, "assure.ameli.fr": 412981},
 "created_at": 1730000000.0, "accepted_at": 1730000004.2, "ends_at": 1730001804.2,
 "ended_at": null, "ended": null, "network": "wifi", "via": "app",
 "paused_why": null,                   // the phone's PAUSE reason, kept after its tunnel closed (`wifi_only`, `background`…)
 "card": "bip-exit-7kTzp2SfgolA"}      // the card it was accepted on (absent when started from the app)
```

`used_bytes` = `up + down` (shown, never capped).

### The card (in `GET /v1/approvals`, the conversation and the Boîte)

```json
{"run_id": "bip-exit-<id>", "request_id": "<id>", "agent": "vie",
 "choices": ["once", "deny"],
 "description": "Ameli refuse les serveurs. Vie peut passer par ta connexion pour ameli.fr.",
 "bip_exit": {"site": "ameli.fr", "host": "www.ameli.fr", "reason": "Cloudflare challenge",
              "kind": "ask",                       // "ask": after a refusal; "restart": a « Toujours » site, no phone
              "wifi_only": false}}
```

Buttons: `once` « Passer par mon téléphone », `deny` « Non ». On `once`
the app that answered becomes the exit: it shows the consent sheet the first time (§8), then starts its relay with
the session it got back. An app that cannot relay answers anyway; the session waits `accepted` (streams `paused`)
until a phone carries it or `idle` ends it.

The push for a new card is a bridge card push (category `BRIDGE_CARD`, `t: "connector"`, no button): it opens the conversation on the
card. Tapping « Passer par mon téléphone » there starts the relay (Android: a foreground-service start from a visible
activity, allowed).

## 5. The tunnel

`GET /v1/exit/tunnel`, WebSocket over the place's HTTPS door (port 443; a LAN door's certificate is pinned like the
app's other requests, a `*.bipagents.com` name has a public certificate).

- **Auth**: `Authorization: Bearer <key>`: the app's key for this place, the bridge key or the device's own key
  (device_keys.rs: every phone but the first of a place holds one; until 04/12 the tunnel took the bridge key only, and
  those phones got a `401`). Debug builds and tests may use the `[phone_exit] token_sha256` token. Wrong or missing:
  `401` (counted by the wrong-key guard, `429` once blocked, as the other routes; only a key presented and refused
  makes the agent say `phone_refused`). Feature off: `404`.
- The key goes, the tunnel goes: a device removed (`DELETE /v1/device-keys/{id}`) closes the tunnel it opened, a
  reopen (every key changed) closes any, `BYE unauthorized` (the key is checked again once the tunnel is the hub's).
- One tunnel per place: a new one replaces the one before (`BYE replaced` to the old).
- The bridge pings every 20 s; clients answer pongs (WebSocket libraries do).
- A frame is one **binary** message: `type u8 | stream u32 BE | length u32 BE | payload`, payload ≤ 64 KiB.
  A text message, a bad frame, or a bigger payload ends the tunnel (`protocol`).

| Type | Name | Way | Stream | Payload |
|---|---|---|---|---|
| 1 | `HELLO` | phone → bridge, first, within 10 s | 0 | JSON `{"v": 1, "device": "<stable random id>", "platform": "android"\|"ios", "app": "<version>", "network": "wifi"\|"cellular"\|"other", "sessions": ["<id>", …]}` |
| 13 | `WELCOME` | bridge → phone, after `HELLO` and each `SESSIONS` | 0 | JSON `{"v": 1, "sessions": [Session], "refused": [{"id", "why"}]}`: the sessions this tunnel carries now (their `used_bytes` so far), the ones it may not carry and why (`ended:<reason>`, `unknown`, `not_allowed`) |
| 14 | `SESSIONS` | phone → bridge | 0 | JSON `{"sessions": ["<id>", …]}`: the full set the phone carries now (a card accepted while relaying adds one) |
| 2 | `OPEN` | bridge → phone | new id | JSON `{"host", "port": 443, "agent", "session"}` |
| 3 | `OPEN_OK` | phone → bridge | id | empty |
| 4 | `OPEN_ERR` | phone → bridge | id | reason code (§6), ASCII |
| 5 | `DATA` | both | id | bytes (TLS records, opaque), ≤ 16 KiB per frame |
| 6 | `WINDOW` | both | id | u32 BE: bytes the receiver consumed (credit given back) |
| 7 | `FIN` | both | id | empty: this side will send no more |
| 8 | `RST` | both | id | empty: the stream is dead |
| 9 | `PAUSE` | phone → bridge | 0 | JSON `{"why": "wifi_only"\|"background"\|"user"\|"network"}`: refuse new streams until `RESUME` (or a new tunnel). The phone may then close the tunnel without `BYE`: its sessions stay `paused` with that reason (streams refused `wifi_only` or `paused` at once, not waited for) until it comes back or the idle limit ends them |
| 10 | `RESUME` | phone → bridge | 0 | empty or `{}` |
| 11 | `STATS` | phone → bridge, every 5 s | 0 | JSON `{"network", "up", "down", "streams"}` (informative: the bridge counts the MB itself) |
| 15 | `END` | both | 0 | JSON `{"id", "why"}`: one session over (bridge → phone: `expired`, `idle`, `user_stop`, `off`, `task_done`; phone → bridge: `user_stop`). Its open streams get `RST` |
| 16 | `USAGE` | bridge → phone, every 5 s while relaying | 0 | JSON `{"sessions": [{"id", "used_bytes", "state"}]}`: for the notification's MB |
| 12 | `BYE` | both | 0 | reason: `user_stop`, `off`, `replaced`, `no_session` (nothing left to carry), `protocol` |

**Flow control.** Each side may have `WINDOW` = 256 KiB of a stream unacknowledged; the receiver sends `WINDOW n`
after consuming ≥ 64 KiB. A sender never exceeds its credit.

**Streams.** The bridge sends `OPEN`; the phone runs its checks (§6), resolves the name, connects to the checked
address (no second resolution), then `OPEN_OK` (or `OPEN_ERR reason`) within 25 s. The first bytes the bridge sends
are the ClientHello; the phone checks its server name equals `host` (else `RST`). Then `DATA` both ways; `FIN` each
way; `RST` on any error.

**Reconnect.** On a network change the phone reconnects **at once** (no back-off for the first try; then 1 s, 2 s, 5 s,
10 s) and sends `HELLO` with the same sessions. Streams of the old tunnel are lost (the agent reloads: it is told
`network_changed`). After `BYE`, an `END` of its last session, or a 401/404, the phone stops and does not reconnect.

**The phone's list only narrows.** `WELCOME` lists only sessions the phone named in `HELLO`/`SESSIONS` (never one it did
not ask for), and the bridge only `OPEN`s streams for the sessions the tunnel carries. The phone keeps its own list
(the sites accepted on it) and intersects it with `WELCOME`: a `WELCOME` can withdraw a session or a site, never add one.

## 6. Checks and refusal codes

The bridge refuses before asking the phone; **the phone checks again and has the last word** (a compromised place
cannot widen it): its own list (the sites of the sessions it carries, exact or subdomain), port 443 only, never an
address literal (IPv4, IPv6, decimal/hex forms, NAT64 `64:ff9b::/96` and `64:ff9b:1::/48`, 6to4 `2002::/16`,
`::ffff:`), never a local name (no dot, `.local`, `.lan`, `.home`, `.internal`, `.localhost`, `.arpa`, `.test`,
`.invalid`, `.localdomain`), after resolving never a private, loopback, link-local, shared (100.64/10), multicast,
reserved, ULA, or NAT64/6to4-wrapped private address (a carrier's DNS64 `64:ff9b::/96` answer is judged by the IPv4
inside), the SNI equal to the host.

Codes (snake_case; `OPEN_ERR` payloads, the hub's answers to the proxy, the agent's notes):

| Code | Who | Meaning |
|---|---|---|
| `paused` | bridge | the phone that carried this site's session carries it no more (stopped, put away, network lost) |
| `not_started` | bridge | the person said yes but no phone ever carried the session (no phone came: the relay never started on it): never told as a network trouble |
| `phone_refused` | bridge | the same, and a phone's tunnel was refused for its key in the last 2 min (it tried, it was not accepted) |
| `wifi_only` | both | the phone is on mobile data and the person allows Wi-Fi only |
| `not_allowed` | both | the site is not in a live session or « Toujours » for this agent (or the agent is not the person's own) |
| `expired` | bridge | the session's time limit is reached |
| `off` | bridge | the person (« Autoriser ») or the place switched it off |
| `rate` | bridge | too many new streams this minute |
| `literal_ip`, `local_name`, `bad_name`, `port` | both | the name or port |
| `public_suffix` | bridge | the name is a public suffix itself (`github.io`, `co.uk`): no site of its own (the site is the registrable domain by the Public Suffix List, its private section included: `alice.github.io`) |
| `private` | both | the name resolves to a private/local address |
| `dns`, `connect` | phone | could not resolve / connect |
| `sni_mismatch`, `sni_missing`, `not_tls` | both | the first bytes are not a ClientHello for that host |

A stream the client closes before sending its ClientHello (Chrome's preconnects) is logged `closed_before_hello`,
never as a refusal.

## 7. What the agent is told

- The browser tool appends one plain line to a page that failed because the phone refused (the bridge keeps each
  agent's last refusals for 2 min), e.g. « Phone exit (vinted.fr, not_started): your person said yes, but their phone
  never connected … Do NOT say the site blocks you, do NOT blame their Wi-Fi or mobile network …
  Never say « relay », « server » or « session ». » (04/12: `paused` read « … or it lost its network », and the agent
  blamed the person's Wi-Fi when their phone had been refused).
- A page that is a challenge or block page for servers (Cloudflare « Just a moment », DataDome, PerimeterX,
  « Access denied » 403) gets a line too: the card was made for the person (or why not: « Jamais », not the person's
  own agent, feature off), and « never solve a CAPTCHA ». When the phone exit doesn't take it (no card: live
  already, « Jamais », not the person's own agent, feature off) or the check is a widget (Turnstile, hCaptcha, a
  reCAPTCHA box…: the phone's address doesn't help), the browser hands it to the person, phone exit or not
  (antibot-guard, 22/11, browser_mcp.rs `hand_over`): a Boîte line « Prends la main », the call waiting for their hand,
  the site not opened again in that turn.
- A page that **bans** the server's address, with nothing to pass (Cloudflare's block page 1005/1020 « Access denied |
  … used Cloudflare to restrict access », Akamai's « Access Denied » with its « Reference # », Imperva's « Request
  unsuccessful »), is never handed to the person: their hand drives the same browser from the same address (Alex,
  01/12). Where the phone exit is offered, its card is asked at once; else the agent is told at once that the site
  refuses servers. No Boîte line, no wait (browser_mcp.rs `Verdict::Banned`, phone_exit/agent.rs `ban_text`).
- `ask_phone_exit` (bridge MCP tool, owned agents only, listed while the person's « Autoriser » is on, always in view
  then: tool_diet.rs): `{"site", "reason"}` makes the card (or says it is waiting,
  already live, or why not); `done` (an older tool list) is answered and ends nothing.
- **Where the card goes** (04/12): in the conversation whose turn asked (card_place.rs), with its push. The browser's
  `ASK` says its call's agent session (`ASK <agent> <host> @<session> <kind>`); a sub-agent (`delegate_task`: a session
  of its own) asks for the turn it was delegated from (its parent in the session store); a background task's card shows
  where the task was asked too (`report_of`). A task's own browser asks as its agent (it asked as `<agent>--<job>`).
- **A background task waits** for the person's answer (04/12, Alex's Vinted job gave up « carte pas validée à temps »):
  its browser's call, after a block or ban page or a refusal while a card waits, asks where the phone stands (`STATE`)
  for what is left of the request timeout (≤ 10 min): « Oui »: reload and go on; no answer yet: ask again with
  `ask_phone_exit`, which waits too (`task_wait_seconds`). A « Oui » given after the task ended brings the agent back in
  the conversation the task was asked from (never the task's own, hidden one), to start it again — never after the
  person stopped it (their conversation's stop): then it resumes nothing.

## 8. Apps

- **Consent, once per phone** (plain words; Play's prominent disclosure): what goes through the phone (encrypted
  connections of your own agent to the sites you accept, only while you allow it), what the phone sees (the site's
  name and volumes, never the content), that the site sees your internet address, that it may use mobile data (or
  Wi-Fi only, if chosen), that you can stop at any time, and that it is never for someone else. An explicit tap; refusing answers
  the card « Non ».
- **During a session**: Android, a `specialUse` foreground service (subtype `agent-browsing-relay`) with the
  notification « <Agent> navigue depuis ce téléphone : ameli.fr · 3,2 Mo » and « Arrêter »; iOS, the « Relais »
  screen (foreground; ~30 s grace in background, then `PAUSE {"why":"background"}` and the tunnel closed, no `BYE`:
  the sessions stay `paused` until the app is back or the idle limit ends them).
- **Settings › « Navigation par mon téléphone »**: « Autoriser mes agents à passer par ce téléphone », the per-site
  list (Toujours / Demander / Jamais, minimal route), « Seulement en Wi-Fi » (off by default), the journal (one line per session: agent, sites, MB, duration, how it ended).
- **Journal**: each ended session is also one Boîte line, e.g. « Vie a navigué via ton téléphone : ameli.fr ·
  6,2 Mo · 4 min · tâche finie ».

## 9. bridge.toml

```toml
[phone_exit]
enabled = true            # the feature on this place (unwritten: on for every place of the offer, off elsewhere)
max_minutes = 120         # internal time limit per session (not a setting of the person)
idle_minutes = 10
connections_per_minute = 120
# task_wait_seconds = 600 # a background task's ask_phone_exit waits this long for the person's answer (max 1500)
# token_sha256 = "…"      # tests and debug builds only: SHA-256 of a debug token accepted instead of the bridge key
# hub_resolve = true      # the hub also resolves and refuses names pointing to private addresses here
```

`enabled` written always wins (a value that isn't a boolean counts as false). Unwritten, it is on for **every place
of the offer** (Alex, 01/12, 1.2: Bip always offers the person's phone before a site that bans the server; from
30/11 on the pre-test places only) and off on a self-hosted install (`bridge-rs/src/phone_exit/by_default.rs`): a
place of the offer has the guichet's address and its token in its backup settings (`agent_email.rs place_token`),
read in the config's `place_home`.
