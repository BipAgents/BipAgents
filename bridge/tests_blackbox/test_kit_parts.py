"""The suite's cut in parts (bbkit/parts.py): no file lost, none twice, the parts about as long."""
import json
from pathlib import Path

import pytest

from bbkit.parts import files_of

HERE = Path(__file__).parent


@pytest.mark.parametrize("parts", [1, 3, 4])
def test_each_file_is_in_exactly_one_part(parts):
    files = [p.name for p in HERE.glob("test_*.py")]
    seconds = json.loads((HERE / "durations.json").read_text())
    cut = [files_of(f"{k}/{parts}", files, seconds) for k in range(1, parts + 1)]
    assert sorted(f for part in cut for f in part) == sorted(files)
    lengths = [sum(seconds.get(f, 0) for f in part) for part in cut]
    assert max(lengths) < 1.2 * sum(lengths) / parts, lengths


@pytest.mark.parametrize("part", ["0/4", "5/4"])
def test_a_part_that_does_not_exist_is_refused(part):
    with pytest.raises(ValueError):
        files_of(part, ["test_a.py"], {})
