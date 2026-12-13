"""Opt-in Hermes job lists. Other routes still belong to FakeHermes."""
import time
from copy import deepcopy

from starlette.responses import JSONResponse

from bbkit.common import AUTH, HERMES_KEY
from bbkit.servers import wait_until


class HermesJobs:
    def __init__(self, rows, prefix="", key=HERMES_KEY):
        self.rows = deepcopy(rows)
        self.listings = []
        self.prefix = prefix
        self.path = prefix + "/api/jobs"
        self.key = key

    def __call__(self, seen):
        if seen.path != self.path and not seen.path.startswith(self.path + "/"):
            return None
        # Overrides run before FakeHermes checks the profile key.
        if seen.header("authorization") != f"Bearer {self.key}":
            return JSONResponse({"error": "bad key"}, status_code=401)
        if seen.method == "GET" and seen.path == self.path:
            if seen.query != "include_disabled=true":
                return JSONResponse({"error": "incomplete listing"}, status_code=400)
            response = JSONResponse({"jobs": self.rows})
            self.listings.append(deepcopy(self.rows))
            return response
        if seen.method == "DELETE":
            for i, row in enumerate(self.rows):
                if seen.path == f"{self.path}/{row['id']}":
                    self.rows.pop(i)
                    return JSONResponse({"ok": True})
        return JSONResponse({"error": "unknown job"}, status_code=404)

    def check(self, hermes, *expected):
        """Use the server's receipt order, including failed attempts and intercepted replies."""
        actual = []
        for r in hermes.seen():
            if r.path.startswith(self.path):
                assert r.header("authorization") == f"Bearer {self.key}"
                if r.method == "GET" and r.url == self.path + "?include_disabled=true":
                    actual.append("GET")
                elif r.method == "DELETE" and r.path.startswith(self.path + "/") and not r.query:
                    actual.append("DELETE " + r.path[len(self.path) + 1:])
                else:
                    raise AssertionError((r.method, r.url))
            elif r.method == "POST" and r.path == self.prefix + "/v1/runs":
                assert r.header("authorization") == f"Bearer {self.key}"
                actual.append("RUN")
        assert actual == list(expected), actual


def listed(bridge, agent="wellness"):
    response = bridge.get(f"/v1/agents/{agent}/routines", headers=AUTH)
    assert response.status_code == 200, response.text
    return response.json()["jobs"]


def assert_inert(bridge, job):
    assert listed(bridge) == []
    for action in ("run", "resume"):
        refused = bridge.post(f"/v1/routines/{job}/{action}", headers=AUTH)
        assert refused.status_code == 404, refused.text
    assert not bridge.fakes.hermes.started


def restart_and_wait_for_scan(bridge):
    # The scheduler visits agents serially. A new, last profile proves the restarted
    # bridge has passed wellness even when it must never ask for its jobs again.
    hermes = bridge.fakes.hermes
    bridge.config["agents"]["zzcheck"] = {"hermes_url": hermes.url + "/p/zzcheck", "hermes_key": HERMES_KEY}
    bridge.restart()
    assert wait_until(lambda: hermes.seen("/p/zzcheck/api/jobs", "GET"), timeout=15), bridge.log_tail()
    time.sleep(2)  # keep observing any turns spawned by that first tick
