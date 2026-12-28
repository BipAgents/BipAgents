"""Run unchanged against ordinary binds (control) and the bridge view."""
import os
import subprocess
import shutil
import sqlite3
import tarfile
from pathlib import Path

def check(folder, protected):
    name = bytes([111, 108, 100]).decode()
    target = folder / name
    before = b'first'
    if not protected:
        target.write_bytes(before)
    assert target.read_bytes() == before
    for op in (lambda: target.unlink(), lambda: os.truncate(target, 0),
               lambda: target.write_bytes(b'changed'),
               lambda: target.open('r+b').write(b'changed')):
        try:
            op()
        except PermissionError:
            assert protected
        else:
            assert not protected, "unguarded write"
            target.write_bytes(before)
        assert target.read_bytes() == before
    temp = folder / 'other'
    temp.write_bytes(b'other')
    try:
        os.replace(temp, target)
    except PermissionError:
        assert protected
    else:
        assert not protected
        target.write_bytes(before)
    empty = folder / 'empty'
    empty.mkdir()
    empty.rmdir()
    if protected:
        original = folder / 'original-dir'
        try:
            original.rmdir()
        except PermissionError:
            pass
        else:
            raise AssertionError("removed a protected folder")
    for runner in [
        ['node', '-e', '''const fs = require('fs');
            const path = process.argv[1] + '/' + ['o','ld'].join('');
            fs.truncateSync(path, 0)'''],
        ['sh', '-c', 'p="$1/o"; rm "${p}ld"', 'test'],
    ]:
        result = subprocess.run(runner + [str(folder)], capture_output=True)
        if protected:
            assert result.returncode and (b'EPERM' in result.stderr or b'Operation not permitted' in result.stderr), result
        else:
            assert result.returncode == 0, result
            target.write_bytes(before)
    assert target.read_bytes() == before
    with target.open('ab') as f:
        f.write(b'+')
    assert target.read_bytes() == before + b'+'
    assert name in os.listdir(folder)
    print(folder, 'ok')

check(Path('/workspace'), False)
for name in ('partage', 'envoi', 'photos'):
    check(Path('/') / name, name != 'photos')   # /photos: the person's folder, the agent's own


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
