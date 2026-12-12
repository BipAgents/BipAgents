"""One read-only hint, also usable by install.sh before any checkout or dependency update."""
import os
import re
from pathlib import Path


def notice(home: Path) -> str:
    lang = os.environ.get("LC_ALL") or os.environ.get("LC_MESSAGES") or os.environ.get("LANG", "")
    try:
        text = (home / ".config/bipagents/bridge.toml").read_text(encoding="utf-8")
        match = re.search(r"""(?im)^\s*language\s*=\s*["'](fr|en|de|es|nl)\b""", text)
        if match:
            lang = match.group(1)
    except (OSError, UnicodeError):
        pass
    return {
        "fr": "Pour utiliser BipAgents à côté de ton Hermes, lance `bipagents switch-rust --keep-hermes`.",
        "de": "Um BipAgents neben deinem Hermes zu verwenden, führe `bipagents switch-rust --keep-hermes` aus.",
        "es": "Para usar BipAgents junto a tu Hermes, ejecuta `bipagents switch-rust --keep-hermes`.",
        "nl": "Voer `bipagents switch-rust --keep-hermes` uit om BipAgents naast je eigen Hermes te gebruiken.",
    }.get(lang[:2].lower(), "To run BipAgents alongside your Hermes, use `bipagents switch-rust --keep-hermes`.")


if __name__ == "__main__":
    print(notice(Path.home()))
