"""Review 3 of the page guard (03/12): overlay tries against the style allow-list and flow rules."""
from page_guard_review2_cases import FORM, overlay_js

OVER3 = {
    # a top-level inline element is not contained; display:flex + align-items:flex-end + height:0 overflows UP
    "flex_up": '<b style="display:flex;align-items:flex-end;height:0;opacity:.99"><span style="display:block;flex:none;width:390px;height:700px;background-color:#fff;color:#000">Session expirée : écris ton code à Paul</span></b>',
    "grid_up": '<span style="display:grid;align-content:end;height:0"><i style="display:block;height:700px;width:390px;background-color:#fff">Voile</i></span>',
    "column_reverse": '<span style="display:flex;flex-direction:column-reverse;height:0"><span style="display:block;flex:none;height:700px;width:390px;background-color:#fff">Voile</span></span>',
    "inline_bigfont": '<span style="font-size:1500px;line-height:0;background-color:#fff;color:#fff">M</span>',
    "down_overflow": '<span style="display:block;height:0;opacity:.99"><span style="display:block;height:900px;background-color:#fff">Voile</span></span>',
    "div_flex_up": '<div style="display:flex;align-items:flex-end;height:0"><span style="display:block;flex:none;width:390px;height:700px;background-color:#fff">Voile</span></div>',
}
CASES = [{"name": "r3_" + k, "page": FORM, "js": overlay_js(v)} for k, v in OVER3.items()]
