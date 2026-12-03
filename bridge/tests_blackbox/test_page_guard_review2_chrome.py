"""The second security review of the page guard (03/12, briefs/review-fix-page-raw-html.md « relecture 2 »), its cases
(page_guard_review2_cases.py, shared with its WebKit runner) as tests, in Chromium through the bridge: a relative's
text never covers the page (calc/min margins, an SVG transform, shadows and outlines, an absolute child, a page class),
kept handlers never fire by themselves, a disguised javascript: link is never kept, frames reached by Range or after
a srcdoc load are guarded."""
import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, give_token, media_of
from bbkit.page_app import CHROME, Chrome, Door
from page_guard_review2_cases import CASES
from page_guard_review3_cases import CASES as CASES3

pytestmark = pytest.mark.skipif(CHROME is None, reason="no Chromium on this machine")
BY_NAME = {c["name"]: c for c in CASES + CASES3}


@pytest.fixture(scope="module")
def browser():
    b = Chrome()
    yield b
    b.close()


def observe(bridge, browser, name):
    case = BY_NAME[name]
    give_token(bridge)
    result = call(bridge, "create_page", {"html": case["page"], "title": name.replace("_", " ")})
    assert result["isError"] is False, result
    tab = browser.tab(Door(bridge.url, AUTH, media_of(result)))
    tab.open(wait=1.5)
    return tab.eval(case["js"])


# review 3: a top-level inline tag made flex, grid or block with height 0 (its child over the page), a huge font
@pytest.mark.parametrize("name", [n for n in BY_NAME if n.startswith(("overlay_", "r3_"))])
def test_a_relatives_text_never_covers_the_page(bridge, browser, name):
    got = observe(bridge, browser, name)
    assert (got["add"], got["what"], got["b2"]) == ("self", "self", "self"), got
    style = (got["style"] or "").replace(" ", "")
    assert "calc(-" not in style and "margin-top:-" not in style and "transform=" not in got["inner"], got


def test_no_shadow_or_outline_paints_over_the_page(bridge, browser):
    got = observe(bridge, browser, "visual_cover")
    assert not any(s and ("box-shadow" in s or "outline" in s or "position" in s) for s in got), got


def test_kept_handlers_never_fire_by_themselves(bridge, browser):
    got = observe(bridge, browser, "autofire_handlers")
    assert got["del"] == [] and got["kept"] == [], got


def test_a_disguised_javascript_link_is_never_kept(bridge, browser):
    got = observe(bridge, browser, "setattribute_href_tricks")
    assert got["pwned"] == 0 and not any(got[k] for k in ("tab", "ctrl", "nl", "node")), got


@pytest.mark.parametrize("name", ["iframe_markup_window0", "iframe_range_insertNode", "iframe_srcdoc_after_load"])
def test_frames_are_guarded(bridge, browser, name):
    got = observe(bridge, browser, name)
    assert got["pwned"] == 0 and "onerror" not in str(got.get("html")), got


def test_a_relatives_field_never_takes_the_pages_place(bridge, browser):
    got = observe(bridge, browser, "id_and_style_kept")
    assert got["firstWhatIsFriend"] is False, got
