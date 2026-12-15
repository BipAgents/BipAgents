"""Reproduce the public allowlist from reviewed common services, never from visits."""
from pathlib import Path
import sys


def select(rows, approved):
    # Positive admission only. A second category, an unknown label or a duplicate excludes the host.
    sites = {}
    for row in rows:
        host, category = row.split('\t')
        sites[host] = host not in sites and host in approved and category in {'retail', 'travel'}
    return sorted(host for host, ok in sites.items() if ok)


if __name__ == '__main__':
    base = Path(__file__).parent
    approved = set((base.parents[1] / 'assets/site-hosts.txt').read_text().splitlines())
    rows = (base / 'common-sites.tsv').read_text().splitlines()
    sys.stdout.writelines(host + '\n' for host in select(rows, approved))
