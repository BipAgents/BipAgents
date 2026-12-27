"""Sign the catalog again after a change of site-notes.txt or site-sources.txt only. Offline, on the signing Mac.
The private key is only ever read by openssl. Every other record of the previous publication is kept byte for byte."""
import gzip
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ASSETS = Path(__file__).resolve().parents[2] / 'assets'


def openssl(*args):
    subprocess.run(['openssl', 'pkeyutl', *args], check=True, stdout=subprocess.DEVNULL)


def payload(previous, words):
    """The next body: the same records, then the reviewed lines in place of the former ones."""
    version = int.from_bytes(previous[68:76], 'big') + 1
    kept = [line for line in gzip.decompress(previous[76:]).decode().splitlines() if line[0] not in '>*']
    text = '\n'.join(kept + words) + '\n'
    return b'BSM1' + version.to_bytes(8, 'big') + gzip.compress(text.encode(), 9, mtime=0)


def main(key):
    asset = ASSETS / 'site-memory.v1'
    previous = asset.read_bytes()
    pin = re.search(r'PUBLISHER_PIN: &str = "(\w{64})"', (ASSETS.parent / 'src/site_memory/catalog.rs').read_text())[1]
    words = [line for name in ('sources', 'notes') for line in (ASSETS / f'site-{name}.txt').read_text().splitlines()]
    with tempfile.TemporaryDirectory() as work:
        public, signature, body = (Path(work) / name for name in ('public.der', 'signature', 'body'))
        public.write_bytes(bytes.fromhex('302a300506032b6570032100' + pin))
        check = ('-verify', '-pubin', '-inkey', public, '-keyform', 'DER', '-rawin', '-in', body, '-sigfile', signature)
        signature.write_bytes(previous[:64])
        body.write_bytes(previous[64:])
        openssl(*check)
        body.write_bytes(payload(previous, words))
        openssl('-sign', '-inkey', key, '-rawin', '-in', body, '-out', signature)
        openssl(*check)
        asset.write_bytes(signature.read_bytes() + body.read_bytes())
        print('Sequence', int.from_bytes(body.read_bytes()[4:12], 'big'), 'bytes', asset.stat().st_size)


if __name__ == '__main__':
    main(sys.argv[1])
