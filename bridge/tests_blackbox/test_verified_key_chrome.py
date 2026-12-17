"""Trusted keyboard activation and payment names on local Chrome fixtures."""
import time
from collections import Counter

import pytest
from test_verified_click_chrome import CHECKOUT, open_cart, pytestmark, shop  # noqa: F401


PAYMENT = CHECKOUT + '<input autocomplete="cc-number">'
RELABEL = """changed=true; plus.textContent='Place order'; plus.onclick=()=>document.title='paid';"""
DETAILS = f"document.body.insertAdjacentHTML('beforeend', `{CHECKOUT}`)"
FORM = """<meta charset=utf-8><form onsubmit="document.title='paid';return false">
<input id=q><button id=go>Continue</button></form>"""


def assert_interrupted(shop, answer):
    assert shop.page("[window.changed, document.title]") == [True, ""], answer
    assert "Read the page again" in answer or "pay_with_card" in answer, answer


@pytest.mark.parametrize("key", ["Enter", " "])
def test_key_after_press(shop, key):
    open_cart(shop, f"plus.focus(); plus.onkeydown=()=>{{{RELABEL}{DETAILS}}}")
    assert_interrupted(shop, shop.tool("press_key", key=key))


@pytest.mark.parametrize("key", ["Enter", " "])
def test_key_on_timer(shop, key):
    counts = Counter()
    for delay in [10, 30, 50] * 5:
        open_cart(shop, f"plus.focus(); plus.onkeydown=()=>setTimeout(()=>{{{RELABEL}{DETAILS}}},{delay})")
        answer = shop.tool("press_key", key=key)
        deadline = time.monotonic() + 2
        while not shop.page("window.changed") and time.monotonic() < deadline:
            time.sleep(.02)
        assert shop.page("window.changed"), answer
        title = shop.page("document.title")
        if not title:
            assert "Read the page again" in answer or "pay_with_card" in answer, answer
        counts[title or "refused"] += 1
    print(f"timed {key!r}: {counts}")
    assert counts["early"] + counts["refused"] == 15, counts


@pytest.mark.parametrize("tool", ["press_key", "press_enter", "newline"])
@pytest.mark.parametrize("change", ["go.textContent='Place order';" + DETAILS,
                                    "go.outerHTML='<button>Place order</button>'",
                                    "go.setAttribute('title','Confirm booking')"])
def test_enter_in_field(shop, tool, change):
    open_cart(shop, f"window.changed=false;q.onkeydown=e=>{{if(e.key==='Enter'){{changed=true;{change}}}}}", FORM)
    if tool == "press_key":
        shop.tool("type_text", selector="#q", text="abc")
        answer = shop.tool("press_key", key="Enter")
    else:
        text = "abc\n" if tool == "newline" else "abc"
        answer = shop.tool("type_text", selector="#q", text=text, press_enter=tool == "press_enter")
    assert_interrupted(shop, answer)


@pytest.mark.parametrize("change", [
    "go.onkeyup=()=>{changed=true;go.textContent='Place order'}",
    "go.onkeydown=()=>{changed=true;q.focus()}",
    "go.onkeydown=()=>{changed=true;go.form.action='/changed'}",
    "go.onkeydown=()=>{changed=true;" + DETAILS + "}",
    "go.onclick=()=>{changed=true;go.textContent='Place order'}",
])
def test_key_release_and_submit(shop, change):
    open_cart(shop, "window.changed=false;go.focus();" + change, FORM)
    assert_interrupted(shop, shop.tool("press_key", key="Space"))


@pytest.mark.parametrize("key, target", [("Enter", "q"), ("Enter", "go"), ("Space", "go"), (" ", "go")])
def test_normal_submission_once(shop, key, target):
    open_cart(shop, f"{target}.focus()", FORM.replace("document.title='paid'", "document.title+='x'"))
    answer = shop.tool("press_key", key=key)
    assert shop.page("document.title") == "x" and "Pressed" in answer, answer


LABELS = {
    "image": '<button id=pay><img alt="Place order"></button>',
    "css": '<style>#pay::after{content:"Place order"}</style><button id=pay></button>',
    "labelledby": '<span id=lb>Place order</span><button id=pay aria-labelledby=lb>→</button>',
    "title": '<button id=pay title="Place order">→</button>',
    "parts": '<span hidden id=a>Place</span><span hidden id=b>order</span><button id=pay aria-labelledby="a b">→</button>',
    "anonymous": '<form><button id=pay>→</button></form>',
    "submit": '<form id=f></form><button form=f id=pay>Confirm</button>',
    "image-input": '<form><input type=image id=pay></form>',
    "role": '<div role=button id=pay>→</div>',
}


@pytest.mark.parametrize("kind", LABELS)
def test_checkout_payment_label(shop, kind):
    markup = '<meta charset=utf-8><style>#pay{width:120px;height:40px}</style>' + PAYMENT + LABELS[kind]
    open_cart(shop, "window.presses=0;pay.onpointerdown=()=>presses++;pay.onclick=()=>{document.title='paid';return false}", markup)
    answer = shop.tool("click_element", selector="#pay")
    assert shop.page("[presses, document.title]") == [0, ""], answer
    assert "pay_with_card" in answer, answer


@pytest.mark.parametrize("kind", ["image", "css", "labelledby", "title"])
def test_name_changes_during_press(shop, kind):
    markup = '<meta charset=utf-8><style>#pay{width:120px;height:40px}</style>' + LABELS[kind].replace("Place order", "Continue")
    change = {"image": "pay.firstChild.alt='Place order'",
              "css": "document.styleSheets[1].cssRules[0].style.content='\"Place order\"'",
              "labelledby": "lb.textContent='Place order'",
              "title": "pay.title='Place order'"}[kind]
    open_cart(shop, "window.changed=false;pay.onclick=()=>document.title='paid';"
              f"pay.onmousedown=()=>{{changed=true;{change}}}", markup)
    assert_interrupted(shop, shop.tool("click_element", selector="#pay"))


@pytest.mark.parametrize("key", ["Enter", "Space", "Return", "NumpadEnter", "\r", "\n"])
def test_keys_never_activate_at_payment(shop, key):
    open_cart(shop, "window.keys=0;go.focus();go.onkeydown=()=>keys++", PAYMENT + FORM)
    answer = shop.tool("press_key", key=key)
    assert shop.page("[keys, document.title]") == [0, ""], answer
    assert "pay_with_card" in answer, answer


def test_typed_spaces_are_text_but_enter_is_blocked_at_payment(shop):
    open_cart(shop, "window.keys=0;q.onkeydown=e=>{if(e.key==='Enter')keys++}", PAYMENT + FORM)
    answer = shop.tool("type_text", selector="#q", text="New York", press_enter=True)
    assert shop.page("[q.value, keys, document.title]") == ["New York", 0, ""], answer
    assert "pay_with_card" in answer, answer


def test_press_enter_does_not_follow_the_focus_after_change(shop):
    open_cart(shop, "q.onchange=()=>go.focus()", FORM)
    answer = shop.tool("type_text", selector="#q", text="abc", press_enter=True)
    assert shop.page("document.title") == "" and "Read the page again" in answer, answer


@pytest.mark.parametrize("tool", ["click_element", "press_key"])
@pytest.mark.parametrize("markup", [
    '<label for=pay>Place order</label><button id=pay></button>',
    '<button id=pay>Place <span aria-hidden=true>decorative</span> order</button>',
], ids=["native-label", "ax-only"])
def test_chrome_accessible_name(shop, tool, markup):
    # The second button's innerText differs from the name computed by Chrome.
    open_cart(shop, "pay.focus();pay.onclick=()=>document.title=1",
              '<style>#pay{width:160px;height:40px}</style>' + markup)
    args = {"selector": "#pay"} if tool == "click_element" else {"key": "Enter"}
    answer = shop.tool(tool, **args)
    assert "pay_with_card" in answer and shop.page("document.title") == "", answer


@pytest.mark.parametrize("kind", ["image", "css", "labelledby", "title"])
def test_lookup_by_payment_text(shop, kind):
    markup = '<meta charset=utf-8><style>#pay{width:120px;height:40px}</style>' + CHECKOUT + LABELS[kind]
    open_cart(shop, "pay.onclick=()=>document.title=1", markup)
    answer = shop.tool("click_element", text_match="Place order")
    assert "pay_with_card" in answer and shop.page("document.title") == "", answer


@pytest.mark.parametrize("kind", ["replace", "contact", "closed-shadow", "frame"])
def test_space_keeps_the_same_recipient(shop, kind):
    markup = '<button id=go onclick="top.document.title=1">Details</button>'
    if kind == "closed-shadow":
        body = '<div id=host></div>'
        script = ("const root=host.attachShadow({mode:'closed'});root.innerHTML=`" + markup +
                  "`;const button=root.querySelector('button');")
    elif kind == "frame":
        body = "<iframe id=host></iframe>"
        script = ("host.contentDocument.body.innerHTML=`" + markup +
                  "`;const button=host.contentDocument.querySelector('button');")
    else:
        body, script = markup, "const button=go;"
    change = {"replace": "const next=button.cloneNode(true);button.replaceWith(next);next.focus()",
              "contact": "document.body.insertAdjacentHTML('beforeend','<h2>Your details</h2><input type=email>')"
              }.get(kind, "button.textContent='Place order'")
    open_cart(shop, script + f"window.changed=false;button.focus();button.onkeydown=()=>{{changed=true;{change}}}", body)
    assert_interrupted(shop, shop.tool("press_key", key=" "))


def test_implicit_image_submitter_outside_form(shop):
    open_cart(shop, "q.focus()", '<form id=f onsubmit="document.title=1;return false"><input id=q></form>'
              '<input type=image form=f alt="Place order">')
    answer = shop.tool("press_key", key="Enter")
    assert "pay_with_card" in answer and shop.page("document.title") == "", answer
