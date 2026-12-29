"""An agent's programs write, replace and delete in its own folders and in those opened to it."""
import os
import subprocess
import shutil
import sqlite3
import tarfile
from pathlib import Path

def check(folder):
    target = folder / 'old'
    for op in (lambda: target.unlink(), lambda: os.truncate(target, 0), lambda: target.write_bytes(b'changed'),
               lambda: target.open('r+b').write(b'changed')):
        target.write_bytes(b'first')
        op()
    other = folder / 'other'
    other.write_bytes(b'other')
    os.replace(other, target)
    assert target.read_bytes() == b'other'
    subprocess.run(['node', '-e', 'require("fs").truncateSync(process.argv[1], 0)', str(target)], check=True)
    subprocess.run(['sh', '-c', 'p="$1/o"; rm "${p}ld"', 'test', str(folder)], check=True)
    assert not target.exists()
    print(folder, 'ok')


for name in ('workspace', 'partage', 'envoi', 'photos'):
    check(Path('/') / name)


def drafts(root):
    d = root / 'drafts'
    d.mkdir()
    f = d / 'draft'
    f.touch()
    f.write_bytes(b'one')
    f.write_bytes(b'two')
    shutil.copy(f, d / 'copy')
    shutil.copy2(f, d / 'copy2')
    shutil.copytree(d, root / 'tree')
    shutil.rmtree(root / 'tree')
    (d / 'copy').replace(f)
    assert f.read_bytes() == b'two'
    moved = Path('/workspace/to-move')
    moved.write_bytes(b'moved')
    shutil.move(moved, d / 'moved')
    assert not moved.exists() and (d / 'moved').read_bytes() == b'moved'
    with tarfile.open(d / 'archive.tar', 'w') as archive:
        archive.add(f, arcname='draft')
    f.unlink()
    with tarfile.open(d / 'archive.tar', 'r') as archive:
        archive.extractall(d, filter='data')
    with sqlite3.connect(d / 'db') as db:
        db.execute('create table t (v)')
        db.execute('insert into t values (42)')
    db.close()
    with sqlite3.connect(d / 'db') as db:
        assert db.execute('select v from t').fetchone() == (42,)
    db.close()
    subprocess.run(['git', 'init', '-q', str(d)], check=True)
    shutil.rmtree(d)
    print(root, 'drafts ok', flush=True)

for folder in ('workspace', 'envoi', 'partage'):
    drafts(Path('/') / folder)
