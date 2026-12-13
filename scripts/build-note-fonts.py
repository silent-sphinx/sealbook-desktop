#!/usr/bin/env python3
"""Builds the fonts notes are set in, from the upstream variable fonts.

Slint's StyledText has no line height of its own and takes the font's, so notes
use a copy of Inter whose vertical metrics leave more room between lines. It has
its own family name, as the rest of the app keeps Inter's compact lines.

Needs fontTools (pip install fonttools). SOURCE holds these files from
https://github.com/google/fonts (ofl/inter and ofl/jetbrainsmono), renamed:
Inter.ttf, Inter-Italic.ttf, JetBrainsMono.ttf, JetBrainsMono-Italic.ttf.

    scripts/build-note-fonts.py SOURCE assets/fonts
"""

import argparse
import shutil
from pathlib import Path

from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

NOTE_FAMILY = "Sealbook Text"
LINE_HEIGHT = 1.6
# Inter's cut for text sizes. Slint cannot vary the optical size.
OPTICAL_SIZE = 14


def spread_lines(font, ratio):
    """Grows the ascent and descent equally until a line is `ratio` em."""
    hhea, os2 = font["hhea"], font["OS/2"]
    wanted = round(font["head"].unitsPerEm * ratio)
    extra = wanted - (hhea.ascent - hhea.descent + hhea.lineGap)
    above = extra // 2
    ascent = hhea.ascent + above
    descent = hhea.descent - (extra - above)
    hhea.ascent = os2.sTypoAscender = ascent
    hhea.descent = os2.sTypoDescender = descent
    hhea.lineGap = os2.sTypoLineGap = 0
    os2.usWinAscent = max(os2.usWinAscent, ascent)
    os2.usWinDescent = max(os2.usWinDescent, -descent)


def rename(font, family, italic):
    style = "Italic" if italic else "Regular"
    postscript = f"{family.replace(' ', '')}-{style}"
    names = {
        1: family,
        2: style,
        3: f"{font['name'].getDebugName(5)};{postscript}",
        4: f"{family} {style}",
        6: postscript,
        16: None,
        17: None,
        25: family.replace(" ", ""),
    }
    for name_id, value in names.items():
        font["name"].removeNames(nameID=name_id)
        if value is not None:
            font["name"].setName(value, name_id, 3, 1, 0x409)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("source", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()

    for source, italic in (("Inter.ttf", False), ("Inter-Italic.ttf", True)):
        font = instantiateVariableFont(
            TTFont(args.source / source), {"opsz": OPTICAL_SIZE}
        )
        if italic:
            font.save(args.out / "Inter-Italic-VariableFont.ttf")
        spread_lines(font, LINE_HEIGHT)
        rename(font, NOTE_FAMILY, italic)
        suffix = "-Italic" if italic else ""
        font.save(args.out / f"SealbookText{suffix}.ttf")

    for name in ("JetBrainsMono.ttf", "JetBrainsMono-Italic.ttf"):
        shutil.copyfile(args.source / name, args.out / name)


if __name__ == "__main__":
    main()
