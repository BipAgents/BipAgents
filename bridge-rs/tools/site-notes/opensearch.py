"""Offline only. Convert a reviewed, locally saved XML descriptor to a bench input."""
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path
from urllib.parse import urlsplit


def descriptors(host, document):
    if len(document) > 65536 or '<!' in document:
        return
    root = ET.fromstring(document)
    if root.tag != '{http://a9.com/-/spec/opensearch/1.1/}OpenSearchDescription':
        return
    for url in root.findall('{*}Url'):
        if (url.get('type') != 'text/html' or url.get('method', 'GET') != 'GET'
                or len(url)):
            continue
        target = urlsplit(url.get('template', ''))
        field = re.fullmatch(r'([A-Za-z_]{1,32})=\{searchTerms\}', target.query)
        if (field and target.scheme == 'https' and target.netloc == host
                and not target.fragment and re.fullmatch(r'/[A-Za-z0-9./_-]{0,64}', target.path)):
            yield f'{host} {host} {target.path} {field[1]}'


if __name__ == '__main__':
    source, filename = sys.argv[1:]
    if source not in (Path(__file__).parents[2] / 'assets/site-hosts.txt').read_text().splitlines():
        raise SystemExit('Unreviewed source')
    for candidate in descriptors(source, Path(filename).read_text(encoding='utf-8')):
        print(candidate)
