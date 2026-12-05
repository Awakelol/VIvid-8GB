"""Transcribe the stats panel and settings menu design (assets/panel/*.json) into Rust data.

The JSON files are the design handoff: every element of every surface in 1x layout pixels
(720p = 1x), in drawing order. This writes crates/victory-gpu/src/host/panel/spec.rs, which the
panel draws from. Run it again after the design changes, then format:

    python scripts/panel-spec.py
    cargo fmt --all
"""
import json
import os

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SOURCE = os.path.join(ROOT, "assets", "panel")
TARGET = os.path.join(ROOT, "crates", "victory-gpu", "src", "host", "panel", "spec.rs")
SURFACES = ["mini", "standard", "expanded", "settings_stats_panel_page", "settings_tools_page"]
FONTS = {
    "Inter-Regular": "Font::Regular",
    "Inter-Medium": "Font::Medium",
    "Inter-SemiBold": "Font::SemiBold",
    "JBMono-Regular": "Font::Mono",
    "JBMono-Bold": "Font::MonoBold",
}
ALIGN = {"left": "Align::Left", "right": "Align::Right", "center": "Align::Center"}


def colour(value):
    return "0x" + value.lstrip("#").upper()


def num(value):
    text = repr(float(value))
    return text if "." in text or "e" in text else text + ".0"


def string(value):
    return json.dumps(value, ensure_ascii=False)


def element(e):
    common = "id: %s, x: %s, y: %s, w: %s, h: %s, colour: %s, glow: %s" % (
        string(e["id"]),
        num(e.get("x", e.get("x1", 0))),
        num(e.get("y", e.get("y1", 0))),
        num(e.get("w", 0)),
        num(e.get("h", 0)),
        colour(e["color"]),
        "true" if e.get("glow") else "false",
    )
    kind = e["type"]
    if kind == "text":
        shape = "Shape::Text { text: %s, font: %s, size: %s, align: %s, spacing: %s, baseline: %s }" % (
            string(e["text"]),
            FONTS[e["font"]],
            num(e["size"]),
            ALIGN[e["align"]],
            num(e["letter_spacing"]),
            num(e["baseline"]),
        )
    elif kind == "box":
        border = "Some(%s)" % colour(e["border"]) if e.get("border") else "None"
        shape = "Shape::Box { radius: %s, border: %s }" % (num(e.get("radius", 0)), border)
    elif kind == "line":
        dash = "Some([%s, %s])" % tuple(num(v) for v in e["dash"]) if e.get("dash") else "None"
        shape = "Shape::Line { x2: %s, y2: %s, width: %s, dash: %s }" % (
            num(e["x2"]),
            num(e["y2"]),
            num(e["width"]),
            dash,
        )
    elif kind == "graph":
        points = ", ".join("f32::NAN" if v is None else num(v) for v in e["sample_points"])
        dots = e.get("dots")
        dots = (
            "Some(Dots { colour: %s, radius: %s, sample: &[%s] })"
            % (colour(dots["color"]), num(dots["radius"]), ", ".join(str(i) for i in dots["indices"]))
            if dots
            else "None"
        )
        background = "Some(%s)" % colour(e["background"]) if e.get("background") else "None"
        shape = (
            "Shape::Graph { line_width: %s, low: %s, high: %s, background: %s, dots: %s, sample: &[%s] }"
            % (num(e["line_width"]), num(e["y_min"]), num(e["y_max"]), background, dots, points)
        )
    elif kind == "warning_triangle":
        shape = "Shape::Triangle"
    else:
        raise SystemExit("unknown element type " + kind)
    return "        Element { %s, shape: %s }," % (common, shape)


def main():
    out = [
        "//! The stats panel and settings menu design, transcribed from `assets/panel/*.json` by",
        "//! `scripts/panel-spec.py`. Do not edit by hand: change the JSON and run the script again.",
        "//! Every number is in 1x layout pixels (720p = 1x); element order is drawing order.",
        "",
        "use super::paint::{Align, Dots, Element, Font, Shape, Surface};",
        "",
    ]
    tokens = json.load(open(os.path.join(SOURCE, "tokens.json"), encoding="utf-8"))
    for name, value in sorted(tokens["overlay"].items()):
        if isinstance(value, str):
            out.append("pub(super) const %s: u32 = %s;" % (name.upper(), colour(value)))
    for name, value in sorted(tokens["settings"].items()):
        if isinstance(value, str):
            out.append("pub(super) const MENU_%s: u32 = %s;" % (name.upper(), colour(value)))
    out.append("pub(super) const GLOW_RADIUS: f32 = %s;" % num(tokens["glow"]["radius"]))
    out.append("pub(super) const GLOW_STRENGTH: f32 = %s;" % num(tokens["glow"]["strength"]))
    out.append("")
    for name in SURFACES:
        spec = json.load(open(os.path.join(SOURCE, name + ".json"), encoding="utf-8"))
        out.append("pub(super) static %s: Surface = Surface {" % name.upper())
        out.append("    name: %s," % string(name))
        out.append("    width: %s," % num(spec["width"]))
        out.append("    height: %s," % num(spec["height"]))
        out.append("    radius: %s," % num(spec["radius"]))
        out.append("    background: %s," % colour(spec["background"]))
        out.append("    opacity: %s," % num(spec["background_opacity"]))
        out.append("    border: %s," % colour(spec["border"]))
        out.append("    border_width: %s," % num(spec["border_width"]))
        out.append("    elements: &[")
        out.extend(element(e) for e in spec["elements"])
        out.append("    ],")
        out.append("};")
        out.append("")
    with open(TARGET, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(out))
    print("wrote", os.path.relpath(TARGET, ROOT))


if __name__ == "__main__":
    main()
