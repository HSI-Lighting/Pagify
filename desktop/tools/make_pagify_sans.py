#!/usr/bin/env python3
"""Make Pagify Sans: Liberation Sans with the Arabic of Noto Sans Arabic.

    make_pagify_sans.py LIBERATION_DIR NOTO_DIR OUT_DIR

On Windows a new text box is in Arial, which writes Arabic and Persian too. Liberation Sans,
as wide as Arial letter for letter, does not, and a box is in one font. Both fonts are under
the SIL Open Font License; the result has a name of its own because "Liberation" is reserved.
Needs fontTools (4.38 or later).
"""
import os
import sys

from fontTools.merge import Merger
from fontTools.subset import Options, Subsetter
from fontTools.ttLib import TTFont
from fontTools.ttLib.scaleUpem import scale_upem

liberation, noto, out = sys.argv[1:]
os.makedirs(out, exist_ok=True)
for style in ("Regular", "Bold", "Italic", "BoldItalic"):
    base = TTFont(os.path.join(liberation, f"LiberationSans-{style}.ttf"))
    have = set(base.getBestCmap())
    arabic = TTFont(os.path.join(noto, f"NotoSansArabic-{'Bold' if 'Bold' in style else 'Regular'}.ttf"))
    version = arabic["name"].getDebugName(5)
    options = Options()
    options.layout_features = ["*"]
    options.hinting = False
    only = Subsetter(options)
    only.populate(unicodes=set(arabic.getBestCmap()) - have)
    only.subset(arabic)
    scale_upem(arabic, base["head"].unitsPerEm)
    parts = [os.path.join(out, name) for name in ("a.tmp", "b.tmp")]
    # The merger keeps no hinting; screens it is drawn on by Pagify use none.
    base.save(parts[0])
    arabic.save(parts[1])
    font = Merger().merge(parts)
    for part in parts:
        os.remove(part)
    # The lines and the line under words are Liberation's, that one where Arial has it.
    for table, fields in {
        "hhea": ("ascent", "descent", "lineGap"),
        "OS/2": ("sTypoAscender", "sTypoDescender", "sTypoLineGap", "usWinAscent", "usWinDescent",
                 "yStrikeoutPosition", "yStrikeoutSize", "fsSelection", "usWeightClass", "panose"),
        "head": ("macStyle",),
        "post": ("italicAngle", "underlineThickness"),
    }.items():
        for field in fields:
            setattr(font[table], field, getattr(base[table], field))
    font["post"].underlinePosition = -217
    words = {"Regular": "Regular", "Bold": "Bold", "Italic": "Italic", "BoldItalic": "Bold Italic"}[style]
    names = font["name"]
    names.names = []
    for number, text in {
        0: f"{base['name'].getDebugName(0)}\nArabic: Copyright 2015-2020 Google LLC. All Rights Reserved.",
        1: "Pagify Sans",
        2: words,
        3: f"PagifySans-{style}",
        4: "Pagify Sans" + ("" if style == "Regular" else f" {words}"),
        5: f"Version 1.0; Liberation Sans {base['name'].getDebugName(5)}; Noto Sans Arabic {version}",
        6: "PagifySans" + ("" if style == "Regular" else f"-{style}"),
        13: "This Font Software is licensed under the SIL Open Font License, Version 1.1.",
        14: "https://openfontlicense.org",
    }.items():
        names.setName(text, number, 3, 1, 0x409)
    font.save(os.path.join(out, f"PagifySans-{style}.ttf"))
    cmap = font.getBestCmap()
    wide = base["hmtx"]
    assert all(font["hmtx"][cmap[c]][0] == wide[base.getBestCmap()[c]][0] for c in have if c in cmap), "a letter changed width"
    assert all(ord(c) in cmap for c in "سلامپچژگک۱۲۳Aéя"), "a letter is missing"
    print(style, len(cmap))
