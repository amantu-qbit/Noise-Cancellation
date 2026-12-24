#!/usr/bin/env python3
"""Draws the download buttons of the README: buttons.py (needs fonttools and brotli)

A picture on GitHub cannot bring a font along, so the lettering becomes outlines.
"""
from pathlib import Path

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

HERE = Path(__file__).parent
FONT = HERE / "../../apps/desktop/ui/fonts/latin-normal.woff2"
BUTTONS = [
    ("windows", "Windows", "10 and 11, installer"),
    ("macos", "macOS", "14.2 or newer, disk image"),
    ("linux", "Linux", "deb, rpm and AppImage"),
]
# What lies below, the lettering, and the arrow. The banner has the same colours.
COLOURS = {"light": ("#12333b", "#ffffff", "#ec86b0"), "dark": ("#eeefef", "#1a1c1e", "#b3195f")}
WIDTH, HEIGHT = 288, 84
EDGE = 6  # keeps two buttons apart, beside and below each other


def font(weight):
    face = TTFont(FONT)
    if "fvar" in face:
        axes = {axis.axisTag: axis for axis in face["fvar"].axes}
        weight = min(max(weight, axes["wght"].minValue), axes["wght"].maxValue)
        face = instantiateVariableFont(face, {"wght": weight})
    return face


def lettering(face, text, x, y, size):
    scale, names, glyphs = size / face["head"].unitsPerEm, face.getBestCmap(), face.getGlyphSet()
    pen = SVGPathPen(glyphs, ntos=lambda number: f"{number:.1f}".rstrip("0").rstrip("."))
    for character in text:
        glyph = glyphs[names[ord(character)]]
        glyph.draw(TransformPen(pen, (scale, 0, 0, -scale, x, y)))
        x += glyph.width * scale
    return pen.getCommands()


bold, plain = font(650), font(480)
for name, title, words in BUTTONS:
    for theme, (ground, ink, arrow) in COLOURS.items():
        (HERE / f"get-{name}-{theme}.svg").write_text(f"""\
<svg xmlns="http://www.w3.org/2000/svg" viewBox="-{EDGE} -{EDGE} {WIDTH + 2 * EDGE} {HEIGHT + 2 * EDGE}" width="{WIDTH + 2 * EDGE}" height="{HEIGHT + 2 * EDGE}">
  <title>Download for {title}</title>
  <rect width="{WIDTH}" height="{HEIGHT}" rx="14" fill="{ground}"/>
  <path d="M41 23V50M29 39 41 51 53 39M27 61H55" fill="none" stroke="{arrow}" stroke-width="4" stroke-linecap="round" stroke-linejoin="round"/>
  <path d="{lettering(bold, title, 76, 42, 29)}" fill="{ink}"/>
  <path d="{lettering(plain, words, 76, 64, 17)}" fill="{ink}" fill-opacity=".85"/>
</svg>
""")
