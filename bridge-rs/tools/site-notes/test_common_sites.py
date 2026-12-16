"""Public sharing is a strict, separately reviewed subset of the signed catalog."""
from pathlib import Path
import unittest

from common_sites import select


class CommonSites(unittest.TestCase):
    def test_only_unambiguous_approved_retail_and_travel(self):
        host = "www.example.org"
        for label in ("health", "religion", "politics", "union", "sexuality", "dating", "justice", "unknown", ""):
            with self.subTest(label=label):
                row = f"{host}\t{label}"
                self.assertEqual(select([row], {host}), [])
                for allowed in ("retail", "travel"):
                    good = f"{host}\t{allowed}"
                    self.assertEqual(select([good], {host}), [host])
                    self.assertEqual(select([good], set()), [])
                    for rows in ([row, good], [good, row], [good, good]):
                        self.assertEqual(select(rows, {host}), [])

    def test_reviewed_list_is_exactly_reproducible(self):
        base = Path(__file__).parent
        root = base.parents[1]
        hosts = set((root / "assets/site-hosts.txt").read_text().splitlines())
        rows = (base / "common-sites.tsv").read_text().splitlines()
        expected = select(rows, hosts)
        self.assertEqual(len(expected), len(rows))
        output = (root / "src/site_memory/site-shareable.txt").read_text()
        self.assertEqual(output, "".join(host + "\n" for host in expected))


if __name__ == "__main__":
    unittest.main()
