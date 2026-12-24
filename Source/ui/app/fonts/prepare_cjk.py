"""Generate WalletCJK.otf: the glyphs of Noto Sans CJK SC the window needs.
Run with Python and fonttools 4.69.1, passing NotoSansCJKsc-Regular.otf (its
address and checksum are in LICENSE-WalletCJK.txt) as the only argument, after
the Chinese, Japanese or Korean texts change. lang/check_catalogues.py says
when a sign is missing. Building the app needs neither the source nor fonttools.
"""

import hashlib
import sys
from pathlib import Path

from fontTools import subset

HERE = Path(__file__).resolve().parent
SOURCE_SHA256 = "2c76254f6fc379fddfce0a7e84fb5385bb135d3e399294f6eeb6680d0365b74b"
FAMILY = "Wallet CJK"
# Latin, Cyrillic and Greek letters, punctuation, arrows, boxes, symbols,
# all kana, full-width forms: what is typed or shown beside the texts.
ALWAYS = [(0x20, 0x7E), (0xA0, 0x17F), (0x370, 0x3FF), (0x400, 0x45F), (0x2000, 0x26FF), (0x3000, 0x30FF), (0xFF01, 0xFFEE)]


def wanted():
    signs = {code for first, last in ALWAYS for code in range(first, last + 1)}
    for source in [*(HERE.parent / "lang").rglob("*.po"), *(HERE.parent / "ui").rglob("*.slint"), *(HERE.parent / "src").rglob("*.rs")]:
        signs.update(ord(c) for c in source.read_text(encoding="utf8") if ord(c) >= 0x2E80)
    return signs


def build(source):
    if hashlib.sha256(source.read_bytes()).hexdigest() != SOURCE_SHA256:
        raise ValueError("unexpected Noto Sans CJK source")
    options = subset.Options()
    options.layout_features = ["kern", "ccmp", "locl", "mark", "mkmk"]
    options.name_IDs = ["*"]
    options.recalc_timestamp = False
    options.desubroutinize = False
    options.notdef_outline = True
    font = subset.load_font(source, options)
    picked = subset.Subsetter(options)
    picked.populate(unicodes=wanted())
    picked.subset(font)
    # A renamed variant, distinct from any Noto Sans the user has.
    for record in font["name"].names:
        renamed = {1: FAMILY, 3: FAMILY + " Regular subset", 4: FAMILY + " Regular", 6: "WalletCJK-Regular"}.get(record.nameID)
        if renamed:
            record.string = renamed.encode(record.getEncoding())
    top = font["CFF "].cff
    top.fontNames[0] = "WalletCJK-Regular"
    top.topDictIndex[0].FullName = FAMILY + " Regular"
    top.topDictIndex[0].FamilyName = FAMILY
    subset.save_font(font, HERE / "WalletCJK.otf", options)


if __name__ == "__main__":
    build(Path(sys.argv[1]))
