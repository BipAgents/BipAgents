#!/bin/bash
# Run from bridge-rs/. Use the same pytest assertions, first with Python and then with Rust.
# With a path: the Rust test program is copied there, for the suites that need it (EGRESS_TEST_BIN).
set -euo pipefail
python=${PYTHON:-python3}
driver=$(cargo test --locked -p bip-egress --no-run --message-format=json |
    "$python" -c 'import json,sys; print(next(m["executable"] for m in map(json.loads,sys.stdin) if m.get("executable")))')
unset EGRESS_TEST_BIN
"$python" -m pytest -q assets/sandbox/test_egress_proxy.py
EGRESS_TEST_BIN="$driver" "$python" -m pytest -q assets/sandbox/test_egress_proxy.py
if [ -n "${1:-}" ]; then
    cp "$driver" "$1"
fi
