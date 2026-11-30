"""What the installer shows: the Bip saying hello, numbered steps with a tick, questions in colour. Plain text when the
output is not a terminal, or with NO_COLOR set (https://no-color.org)."""
from __future__ import annotations

import os
import sys

_COLOR = sys.stdout.isatty() and not os.environ.get("NO_COLOR") and os.environ.get("TERM") != "dumb"
_TRUE = os.environ.get("COLORTERM") in ("truecolor", "24bit")


def _rgb(r: int, g: int, b: int, fallback: int) -> str:
    if not _COLOR:
        return ""
    return f"\033[38;2;{r};{g};{b}m" if _TRUE else f"\033[38;5;{fallback}m"


CORAL = _rgb(255, 122, 92, 209)      # the steps' and questions' accent
GREEN = _rgb(59, 196, 120, 78)
GREY = _rgb(140, 145, 160, 245)
RED = _rgb(229, 72, 77, 167)
BOLD = "\033[1m" if _COLOR else ""
RESET = "\033[0m" if _COLOR else ""

# A Bip, as the apps draw it since 1.1: the Goutte, in the « Quotidien » palette (Corail Solaire: light, mid, rich) with
# its eyes and smile in the ink, sampled on 16 × 16 square pixels by scripts/goutte/terminal.py from the pack's drop
# (goutte-design-tokens.json). Two pixel rows per line (« ▀ » in the top one's colour on the bottom one's). Without
# colour the shape alone, the face as holes.
_GOUTTE = ('......mmmm......', '....mllmmmmmm...', '...lllllmmmmmm..', '..mllllllmmmmmm.', '.mmllllllmmmmmm.',
           '.mmllllllmmmmmm.', '.mmlkklllmkkmmmr', 'mmmmkklmmmkkmmmr', 'mmmmmmmmmmmmmmrr', 'mmmmmmmmmmmmmmr.',
           '.mmmmkkmmkkmmrr.', '.mmmmmmkkmmmrrr.', '.mmmmmmmmmmrrr..', '..rrmmmmrrrrrr..', '...rrrrrrrrrr...',
           '......rrrr......')
_TONES = {"l": (255, 204, 184, 223), "m": (244, 143, 118, 210), "r": (222, 98, 70, 167), "k": (22, 20, 23, 233)}


def _cell(top: str, bottom: str) -> str:
    """One terminal cell: two pixels, the top one over the bottom one."""
    if not _COLOR:
        up, down = top in "lmr", bottom in "lmr"
        return "█" if up and down else "▀" if up else "▄" if down else " "
    if top == "." and bottom == ".":
        return " "
    fg = lambda tone: f"\033[38;2;{tone[0]};{tone[1]};{tone[2]}m" if _TRUE else f"\033[38;5;{tone[3]}m"
    bg = lambda tone: f"\033[48;2;{tone[0]};{tone[1]};{tone[2]}m" if _TRUE else f"\033[48;5;{tone[3]}m"
    if bottom == ".":
        return f"{fg(_TONES[top])}▀{RESET}"
    if top == ".":
        return f"{fg(_TONES[bottom])}▄{RESET}"
    return f"{fg(_TONES[top])}{bg(_TONES[bottom])}▀{RESET}"


def bip(mood: str = "hello", says: str = "") -> str:
    """The Bip, saying `says` beside its eyes (the mood is kept for the callers: the apps' still Goutte has one face)."""
    del mood
    bubble = f"  {BOLD}{says}{RESET}" if says else ""
    lines = []
    for row in range(0, len(_GOUTTE), 2):
        top, bottom = _GOUTTE[row], _GOUTTE[row + 1] if row + 1 < len(_GOUTTE) else "." * len(_GOUTTE[row])
        line = "".join(_cell(a, b) for a, b in zip(top, bottom))
        lines.append(" " + line + (bubble if row == 6 else ""))
    return "\n".join(lines)


def banner(user: str, machine: str) -> str:
    hello = f"Hello {user}! Let's install your agents."
    return (f"\n{bip('hello', hello)}\n"
            f"\n{GREY}{'Machine:'} {machine}{RESET}\n")


def step(number: int, total: int, title: str) -> str:
    return f"\n{CORAL}{BOLD}[{number}/{total}]{RESET} {BOLD}{title}{RESET}"


def done(text: str) -> str:
    return f"  {GREEN}✓{RESET} {text}"


def note(text: str) -> str:
    return f"  {GREY}·{RESET} {text}"


def fail(text: str) -> str:
    return f"  {RED}✗{RESET} {text}"


def question(text: str) -> str:
    return f"{CORAL}?{RESET} {BOLD}{text}{RESET}"


def finale(text: str) -> str:
    return f"\n{bip('happy', text)}\n"


def sad(text: str) -> str:
    return f"\n{bip('sad', text)}\n"
