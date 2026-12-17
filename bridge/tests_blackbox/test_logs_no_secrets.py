"""The bridge's log holds no secret and no e-mail address (Google CASA, OWASP ASVS V7 / V8: « the application does not
log credentials, tokens or personal data »). One bridge goes through the paths that handle them: a wrong key at the
door, a device key made, push tokens (APNs, FCM), a mailbox added with a wrong then a right password and read by an
agent over MCP (search, read, draft: addresses in From/To and in the bodies), a « Se connecter avec… » sign-in with its
code, access and refresh tokens, its renewal, its disconnection. Then its whole log (every run of it, every level the
bridge writes at « info » and above) is searched for each of those values and for anything shaped like an e-mail
address or a bearer secret. The log here is the bridge's stdout, what journald keeps on a place."""
import re
import secrets as _secrets

import httpx

from bbkit.common import AUTH
from bbkit.mcp import call, give_token, text_of
from bbkit.servers import wait_until
from test_connections import FakeService, install, sign_in
from test_mailbox import PASSWORD, TOKEN, add_mailbox, mail_bridge

EMAIL = re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}")


def _raw_log(bridge) -> str:
    return bridge.log_path.read_text(encoding="utf-8", errors="replace")


def _leaks(log: str, secrets: dict) -> dict:
    """{name: [the log lines holding it]} for each secret found, its whole value or its first 16 characters."""
    found = {}
    for name, value in secrets.items():
        probes = {value} | ({value[:16]} if len(value) >= 24 else set())
        lines = [line for line in log.splitlines() if any(p in line for p in probes)]
        if lines:
            found[name] = lines[:3]
    return found


def _addresses(log: str) -> list:
    return sorted({m.group(0) for m in EMAIL.finditer(log)})


class LongTokens(FakeService):
    """The fake service with tokens long and random enough to be searched for (its own are « at-1 », « rt-1 »)."""

    def __init__(self):
        super().__init__()
        self.issued = []

    def issue(self):
        body = super().issue()
        body["access_token"] = "at-casa-" + _secrets.token_urlsafe(32)
        body["refresh_token"] = self.refresh_token = "rt-casa-" + _secrets.token_urlsafe(32)
        self.issued += [body["access_token"], body["refresh_token"]]
        return body


def test_mail_device_and_push_paths_log_no_secret_and_no_address(bridges, fakes):
    bridge, _ = mail_bridge(bridges, fakes)
    wrong_key = "wrong-key-" + _secrets.token_hex(20)
    secrets = {"wrong bridge key": wrong_key, "mailbox password": PASSWORD, "wrong mailbox password": "my real password",
               "agent MCP token": TOKEN, "Hermes key": "k" * 32, "model key": "sk-test-key"}

    # The door: a wrong key, in the header and as a query parameter.
    assert bridge.get("/v1/agents", headers={"Authorization": f"Bearer {wrong_key}"}).status_code == 401
    assert bridge.get(f"/v1/agents?key={wrong_key}").status_code == 401

    # A device key made for another device of the person, then used, then removed.
    made = bridge.post("/v1/device-keys", headers=AUTH, json={"name": "iPad de test"})
    if made.status_code == 200:
        device = made.json()
        secrets["device key"] = device["key"]
        assert bridge.get("/v1/agents", headers={"Authorization": f"Bearer {device['key']}"}).status_code == 200
        assert bridge.delete(f"/v1/device-keys/{device['id']}", headers=AUTH).status_code in (200, 204)

    # Push tokens, APNs and FCM.
    apns = _secrets.token_hex(32)
    fcm = "fcm-" + _secrets.token_urlsafe(40)
    secrets.update({"APNs token": apns, "FCM token": fcm})
    assert bridge.post("/v1/devices", headers=AUTH, json={"token": apns, "environment": "sandbox",
                                                         "agent_ids": ["coach"]}).status_code == 200
    assert bridge.post("/v1/devices", headers=AUTH, json={"token": fcm, "environment": "fcm",
                                                         "agent_ids": ["coach"]}).status_code == 200

    # A mailbox: refused once, kept, read and drafted in by the agent.
    assert add_mailbox(bridge, fakes, password="my real password").status_code == 400
    account = add_mailbox(bridge, fakes).json()["id"]
    text_of(call(bridge, "mail_search", {"query": "relevé", "days": 30}, token=TOKEN))
    text_of(call(bridge, "mail_read", {"id": f"{account}|INBOX|102"}, token=TOKEN))
    text_of(call(bridge, "mail_draft", {"to": "sam@example.com", "subject": "Re: Repas dimanche",
                                        "body": "Oui, avec plaisir !", "reply_to_id": f"{account}|INBOX|102"},
                 token=TOKEN))
    assert bridge.logged("mail draft"), "the draft's own log line is the proof the agent's path was logged at all"
    assert bridge.delete(f"/v1/mail/accounts/{account}", headers=AUTH).json() == {"ok": True}
    bridge.stop()

    log = _raw_log(bridge)
    assert log.count("\n") > 10, log
    assert _leaks(log, secrets) == {}
    assert _addresses(log) == []


def test_a_service_sign_in_logs_no_code_and_no_token(bridges, fakes):
    service = LongTokens()
    service.expires_in = 30   # renewed at once (under the renewal margin): the renewal's path is logged too
    try:
        bridge, _ = install(bridges, fakes, service, refresh_seconds=1)
        started, back = sign_in(bridge, service)
        code = re.search(r"[?&]code=([^&]+)", back).group(1)
        # The callback by the browser's own door too (`/oauth/callback?code=…&state=…`), as the phone may open it.
        httpx.get(f"{bridge.url}/oauth/callback?code={code}&state={started['state']}", follow_redirects=False)
        assert bridge.post("/v1/connections/callback", headers=AUTH, json={"url": back}).status_code in (200, 400)
        assert wait_until(lambda: len(service.issued) >= 4, timeout=10), service.issued   # signed in, then renewed
        assert bridge.delete("/v1/connections/notion", headers=AUTH).status_code in (200, 404)
        bridge.stop()
        log = _raw_log(bridge)
        secrets = {f"service token {i}": t for i, t in enumerate(service.issued)}
        secrets["authorization code"] = code
        secrets["PKCE state"] = started["state"]
        assert _leaks(log, secrets) == {}
        assert _addresses(log) == []
    finally:
        service.close()
