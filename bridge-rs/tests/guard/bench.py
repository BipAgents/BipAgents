"""Same container and payload for direct workspace and guarded writes."""
import shutil
import time
from pathlib import Path

src = Path('/workspace/src')
with src.open('wb') as f:
    block = b'a' * 1_000_000
    for _ in range(100):
        f.write(block)
for i in range(3):
    for base in (['workspace', 'partage'] if i % 2 == 0 else ['partage', 'workspace']):
        root = Path('/') / base / ('bench' + str(i))
        root.mkdir()
        t = [time.perf_counter()]
        with src.open('rb') as fi, (root / 'copy').open('wb') as fo:
            shutil.copyfileobj(fi, fo, 1024 * 1024)
        t.append(time.perf_counter())
        with (root / 'copy').open('rb') as f:
            assert sum(map(len, iter(lambda: f.read(1024 * 1024), b''))) == 100_000_000
        t.append(time.perf_counter())
        for n in range(10000):
            (root / str(n)).write_bytes(b'x' * 100)
        t.append(time.perf_counter())
        for n in range(10000):
            assert (root / str(n)).read_bytes() == b'x' * 100
        t.append(time.perf_counter())
        print(base, 'copy read create read-small (ms)', *[round((b-a)*1000,1) for a,b in zip(t,t[1:])], flush=True)
