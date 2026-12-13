"""Optional, synchronous write boundaries for the synthetic private rehearsal."""
import tempfile
from contextlib import contextmanager, nullcontext
from contextvars import ContextVar

_scope = ContextVar("migration_copy_scope", default=None)


@contextmanager
def protecting(scope):
    if _scope.get() is not None:
        raise RuntimeError("nested-copy")
    token = _scope.set(scope)
    try:
        yield
    finally:
        _scope.reset(token)


def check():
    scope = _scope.get()
    if scope is not None:
        scope.check()


def allocated(path):
    scope = _scope.get()
    if scope is not None:
        scope.allocated(path)


def bind_record():
    scope = _scope.get()
    if scope is not None:
        scope.bind_record()


def finish_observation():
    scope = _scope.get()
    if scope is not None:
        scope.close("finished")


def identity():
    scope = _scope.get()
    return scope.identity if scope is not None else None


def temporary(parent, *, snapshot=False):
    scope = _scope.get()
    if scope is None:
        return tempfile.TemporaryDirectory(dir=parent, prefix=None if snapshot else ".restore-")
    # Dedicated, single-use supports. Retain even partial data and pause logs.
    scope.check()
    path = parent / (".snapshot" if snapshot else ".restore")
    path.mkdir(mode=0o700)
    if snapshot:
        scope.allocated(path)
    return nullcontext(path)
