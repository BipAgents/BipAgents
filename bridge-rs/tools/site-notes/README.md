# Public route extraction

Run this offline in the bridge-rs directory, on the bench holding the reviewed captures.

    cargo run --locked --manifest-path tools/site-notes/Cargo.toml -- /bench/captures/*.json > candidates.txt

Only successful, price-checked runs with no exclusion, a matching public screen and a reviewed host pair qualify. The extractor reads the guest part of the trace only. It stops before login, contact, payment, denial or a challenge. The output has no identifiers or query values. Review the small candidate file, never transfer the captures. For each candidate confirm that the shape works with synthetic inputs in a clean guest session before adding it to the publisher's reviewed set. When candidates disagree, resolve the conflict on the bench. The offline signer refuses duplicate source hosts.

The two files in assets, site-hosts.txt and site-memory.txt, are the starter host set and reviewed catalog. Maintain the same copies on the offline signer. An approved host is an exact HTTPS hostname, including its prefix. Never approve a tenant, personal site or sensitive service. Use common, public services whose search page works without an account. No per-site behavior belongs in the extractor.

On a place the browser reads the common site-memory directory next to the bridge database. A SHA-256 filename is only a local index. Protect this directory as browsing history. The browser never uploads a route. The optional updater downloads the entire signed catalog once daily after the operator provisions feed.json with the HTTPS URL and Ed25519 public key pin. Never put signing keys here.

Use `python3 tools/site-notes/opensearch.py HOST FILE.xml` only on the bench, with a saved descriptor reviewed for that exact public host. The script never fetches a URL. Its output is untrusted until checked by the offline publisher's grammar and bench gate. On the fast path only an already loaded declaration can suggest an address, and only with the dictionary from a signed catalog. The city cache is local to the browser process and is never part of a candidate.

Regenerate the public sharing list with `python3 tools/site-notes/common_sites.py > src/site_memory/site-shareable.txt`. The two-column source is a human-reviewed subset of common services in the public shopping bench. Do not rank it with personal visits. Review every hostname for popularity, public ownership, lack of tenants and absence of sensitive categories. Only travel and retail are admitted. Treat any mixed-use or disputed service as excluded. A new list requires a new reviewed build. No runtime override exists.
