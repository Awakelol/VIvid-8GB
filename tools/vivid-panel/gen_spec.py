# Writes crates/larp-gpu/src/overlay/vivid_spec.rs from docs/panel-v2/spec/*.json
# (the panel v2 handoff). Run from the repository root:
#   python tools/vivid-panel/gen_spec.py
# ASCII output only; non-ASCII characters in fixed texts become \u{..} escapes.
import json
import os

SURFACES = ["mini", "standard", "expanded"]
ROOT = os.path.join("docs", "panel-v2", "spec")
OUT = os.path.join("crates", "larp-gpu", "src", "overlay", "vivid_spec.rs")


def colour(h):
    return "0x" + h.lstrip("#").upper()


def f(v):
    s = repr(float(v))
    return s if "." in s or "e" in s else s + ".0"


def text(s):
    out = []
    for ch in s:
        if ch in '"\\':
            out.append("\\" + ch)
        elif 32 <= ord(ch) < 127:
            out.append(ch)
        else:
            out.append("\\u{%x}" % ord(ch))
    return '"' + "".join(out) + '"'


def element(e):
    t = e["type"]
    i = text(e["id"])
    if t == "line":
        return "El::Line { x1: %s, y1: %s, x2: %s, y2: %s, w: %s, c: %s }" % (
            f(e["x1"]), f(e["y1"]), f(e["x2"]), f(e["y2"]), f(e["width"]), colour(e["color"]))
    if t == "box":
        return "El::Rect { id: %s, x: %s, y: %s, w: %s, h: %s, c: %s }" % (
            i, f(e["x"]), f(e["y"]), f(e["w"]), f(e["h"]), colour(e["color"]))
    if t == "text":
        # A value the panel fills in (it has a source, or is the limit) starts
        # empty: the design's sample (its own PC's parts) never shows.
        if "source" in e or e["id"] == "limit_value":
            e = dict(e, text="")
        align = {"left": "Align::Left", "right": "Align::Right", "center": "Align::Center"}[e["align"]]
        return ("El::Text { id: %s, x: %s, w: %s, size: %s, bold: %s, align: %s, spacing: %s, "
                "c: %s, glow: %s, text: %s, baseline: %s }") % (
            i, f(e["x"]), f(e["w"]), f(e["size"]), "true" if e["font"].endswith("Bold") else "false",
            align, f(e.get("letter_spacing", 0)), colour(e["color"]), "true" if e.get("glow") else "false",
            text(e["text"]), f(e["baseline"]))
    if t == "bracket":
        return "El::Bracket { x: %s, y: %s, h: %s, left: %s, stroke: %s, tick: %s, c: %s }" % (
            f(e["x"]), f(e["y"]), f(e["h"]), "true" if e["side"] == "left" else "false",
            f(e["stroke"]), f(e["tick"]), colour(e["color"]))
    if t == "cell_meter":
        return "El::Meter { id: %s, x: %s, y: %s, cells: %d, cell_w: %s, cell_h: %s, gap: %s }" % (
            i, f(e["x"]), f(e["y"]), e["cells"], f(e["cell_w"]), f(e["cell_h"]), f(e["gap"]))
    if t == "bars":
        bands = ", ".join("(%s, %s)" % (f(b["up_to"]), colour(b["color"])) for b in e.get("bands", []))
        return ("El::Bars { id: %s, x: %s, y: %s, h: %s, bars: %d, bar_w: %s, gap: %s, y_max: %s, "
                "bands: &[%s] }") % (
            i, f(e["x"]), f(e["y"]), f(e["h"]), e["bars"], f(e["bar_w"]), f(e["gap"]),
            f(e.get("y_max", 100)), bands)
    if t == "frame":
        return "El::Frame { id: %s, x: %s, y: %s, w: %s, h: %s, c: %s }" % (
            i, f(e["x"]), f(e["y"]), f(e["w"]), f(e["h"]), colour(e["color"]))
    if t == "segment_text":
        return "El::Seg { x: %s, y: %s, unit: %s, stroke: %s, c: %s, text: %s }" % (
            f(e["x"]), f(e["y"]), f(e["unit"]), f(e["stroke"]), colour(e["color"]), text(e["text"]))
    if t == "pixel_strip":
        return "El::Strip { id: %s, x: %s, y: %s, squares: %d, size: %s, gap: %s }" % (
            i, f(e["x"]), f(e["y"]), e["squares"], f(e["size"]), f(e["gap"]))
    raise SystemExit("unknown element type " + t)


# The settings menu: the design's settings page (spec/settings_tools_page.json)
# with its sample rows, preset and buttons replaced by slots the menu fills:
# MAX_ROWS rows, each with its focus box and bar, label, action label, enter
# hint, live marker and value; a focus box and bar for the page header and a
# red frame for the focused chip or button. PAGES squares in the page strip.
MAX_ROWS = 14
PAGES = 8
CHIP = "#1A1A1A"
FOCUS_BG = "#141414"
RED = "#E5361E"
AMBER = "#F2A64A"
TXT = "#F2F2F2"
KEY = "#8C8C8C"
X0 = 16


def base(y, h, size):
    return round(y + (h + 0.73 * size) / 2, 2)


def t(id, x, y, w, h, size, bold, c, s="", align="left"):
    return {"id": id, "type": "text", "x": x, "y": y, "w": w, "h": h, "text": s, "size": size,
            "font": "JBMono-Bold" if bold else "JBMono-Regular", "color": c, "align": align,
            "baseline": base(y, h, size)}


def r(id, x, y, w, h, c):
    return {"id": id, "type": "box", "x": x, "y": y, "w": w, "h": h, "color": c}


def settings_elements():
    d = json.load(open(os.path.join(ROOT, "settings_tools_page.json"), encoding="utf-8"))
    by = {e["id"]: e for e in d["elements"]}
    out = []
    for e in d["elements"]:
        i = e["id"]
        if i.startswith("row") or i.startswith("btn") or i == "more_hint":
            continue
        if i == "preset":
            out.append(r("preset", e["x"], e["y"], e["w"], e["h"], CHIP))
            out.append({"id": "preset_frame", "type": "frame", "x": e["x"], "y": e["y"], "w": e["w"],
                        "h": e["h"], "color": RED})
            continue
        if i == "page_title":
            top, head = 122, 34
            out.append(r("page_focus", X0 + 1, top + 1, 406, head - 1, FOCUS_BG))
            out.append(r("page_focus_bar", X0 + 1, top + 1, 3, head - 1, RED))
        if i in ("help0", "help1", "help2", "status", "preset_value", "page_title", "page_count"):
            e = dict(e, text="")
        if i == "link":
            e = dict(e, text="github.com/Awakelol/VIvid-8GB")
        if i == "page_strip":
            e = dict(e, squares=PAGES, x=414 - PAGES * 6 - (PAGES - 1) * 3)
        out.append(e)
        if i == "box_div":
            for n in range(MAX_ROWS):
                y = 162 + n * 24
                out.append(r("row%d_focus" % n, X0 + 1, y, 406, 24, FOCUS_BG))
                out.append(r("row%d_bar" % n, X0 + 1, y, 3, 24, RED))
                out.append(t("row%d_label" % n, X0 + 12, y, 186, 24, 11, False, TXT))
                out.append(t("row%d_action" % n, X0 + 12, y, 330, 24, 11, True, TXT))
                out.append(t("row%d_enter" % n, 424 - 70, y, 58, 24, 10, False, KEY, "ENTER ›", "right"))
                out.append(r("row%d_live_sq" % n, 216, y + 10, 4, 4, AMBER))
                out.append(t("row%d_live" % n, 223, y, 22, 24, 8, True, AMBER, "LIVE"))
                out.append(t("row%d_value" % n, 248, y, 164, 24, 10, True, TXT, "", "right"))
            out.append(dict(by["more_hint"]))
            for n in range(4):
                b = by["btn%d" % n]
                out.append(r("btn%d" % n, b["x"], b["y"], b["w"], b["h"], CHIP))
                out.append({"id": "btn%d_frame" % n, "type": "frame", "x": b["x"], "y": b["y"], "w": b["w"],
                            "h": b["h"], "color": RED})
                out.append(dict(by["btn%d_text" % n]))
    return d, out


def settings(lines):
    d, els = settings_elements()
    lines.append("pub(super) static SETTINGS: Surface = Surface {")
    lines.append("    w: %s," % f(d["width"]))
    lines.append("    h: %s," % f(d["height"]))
    lines.append("    elements: &[")
    for e in els:
        lines.append("        " + element(e) + ",")
    lines.append("    ],")
    lines.append("};")
    lines.append("")
    lines.append("/// The settings menu's row slots, top first: the ids of each row's focus")
    lines.append("/// box, focus bar, label, action label, enter hint, live square, live text")
    lines.append("/// and value.")
    lines.append("pub static SETTINGS_ROWS: [[&str; 8]; %d] = [" % MAX_ROWS)
    for n in range(MAX_ROWS):
        ids = ", ".join('"row%d_%s"' % (n, k) for k in
                        ("focus", "bar", "label", "action", "enter", "live_sq", "live", "value"))
        lines.append("    [%s]," % ids)
    lines.append("];")
    lines.append("")
    tokens = json.load(open(os.path.join(ROOT, "tokens.json"), encoding="utf-8"))["segment_font"]
    lines.append("/// The segment font of the menu's title: each glyph's width and strokes,")
    lines.append("/// in units of a 6-unit cap height.")
    lines.append("pub(super) const SEG_GAP: f32 = %s;" % f(tokens["gap_units"]))
    lines.append("pub(super) static SEG_GLYPHS: &[(char, f32, &[&[(f32, f32)]])] = &[")
    for ch, g in tokens["glyphs"].items():
        polys = ", ".join("&[" + ", ".join("(%s, %s)" % (f(x), f(y)) for x, y in p) + "]" for p in g["polylines"])
        lines.append("    ('%s', %s, &[%s])," % (ch, f(g["width"]), polys))
    lines.append("];")
    lines.append("")


def main():
    lines = [
        "// @generated by tools/vivid-panel/gen_spec.py from docs/panel-v2/spec/*.json: do not edit by hand.",
        "",
        "use super::vivid::{Align, El, Surface};",
        "",
    ]
    for name in SURFACES:
        d = json.load(open(os.path.join(ROOT, name + ".json"), encoding="utf-8"))
        lines.append("pub(super) static %s: Surface = Surface {" % name.upper())
        lines.append("    w: %s," % f(d["width"]))
        lines.append("    h: %s," % f(d["height"]))
        lines.append("    elements: &[")
        for e in d["elements"]:
            lines.append("        " + element(e) + ",")
        lines.append("    ],")
        lines.append("};")
        lines.append("")
    settings(lines)
    with open(OUT, "w", encoding="ascii", newline="\n") as out:
        out.write("\n".join(lines))


main()
