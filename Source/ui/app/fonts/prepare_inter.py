"""Generate the bundled static Inter GrinSight faces from official rsms/inter v4.1
hinted static TTFs (extras/ttf/Inter-{Regular,Medium,SemiBold,Bold}.ttf).

Run with Python and fontTools, passing the directory containing the four TTFs.
No system font installation or generator dependency is needed to build the app.
"""

import hashlib
import sys
from pathlib import Path

from fontTools.subset import Options, Subsetter
from fontTools.ttLib import TTFont

FAMILY = "Inter GrinSight"
POSTSCRIPT_PREFIX = "InterGrinSight"

# Full Latin (EN/DE/FR + diacritics), Cyrillic (RU), punctuation, currency,
# math/arrows, box drawing, geometric shapes and misc symbols.
UNICODES = (
    list(range(0x0020, 0x0250))
    + list(range(0x0400, 0x0500))
    + list(range(0x2000, 0x20CF))
    + list(range(0x2100, 0x22FF))
    + list(range(0x2500, 0x26FF))
)

EXPECTED_SHA256 = {
    "Regular": "40d692fce188e4471e2b3cba937be967878f631ad3ebbbdcd587687c7ebe0c82",
    "Medium": "97ad806f526e41546d46365bb3a393145f75b7b1568913db74549ad8b8dba872",
    "SemiBold": "78a843fade9d4612a5567302fb595b56976eb5fcebf4fea5a5912d638bafcde3",
    "Bold": "288316099b1e0a47a4716d159098005eef7c0066921f34e3200393dbdb01947f",
}


def find_tnum_map(font: TTFont) -> dict[str, str]:
    mapping: dict[str, str] = {}
    if "GSUB" not in font:
        return mapping
    for feat in font["GSUB"].table.FeatureList.FeatureRecord:
        if feat.FeatureTag == "tnum":
            for idx in feat.Feature.LookupListIndex:
                lk = font["GSUB"].table.LookupList.Lookup[idx]
                for st in lk.SubTable:
                    if hasattr(st, "mapping"):
                        mapping.update(st.mapping)
    return mapping


def build(src_dir: Path) -> None:
    out_dir = Path(__file__).resolve().parent
    for style in ("Regular", "Medium", "SemiBold", "Bold"):
        src = src_dir / f"Inter-{style}.ttf"
        raw = src.read_bytes()
        digest = hashlib.sha256(raw).hexdigest()
        if style in EXPECTED_SHA256 and digest != EXPECTED_SHA256[style]:
            raise ValueError(f"unexpected {src.name} sha256: {digest}")

        font = TTFont(src, recalcTimestamp=False)
        tnum = find_tnum_map(font)
        original_map = font.getBestCmap().copy()
        for table in font["cmap"].tables:
            if table.isUnicode() and table.format != 14:
                for char in "0123456789":
                    key = ord(char)
                    base = original_map.get(key)
                    if base and base in tnum:
                        tabular = tnum[base]
                        if tabular not in font["hmtx"].metrics:
                            raise ValueError(f"missing tabular glyph {tabular}")
                        table.cmap[key] = tabular

        opts = Options()
        opts.name_IDs = "*"
        opts.layout_features = ["kern", "mark", "mkmk", "ccmp", "locl"]
        opts.hinting = True
        opts.glyph_names = True
        subsetter = Subsetter(options=opts)
        subsetter.populate(unicodes=UNICODES)
        subsetter.subset(font)

        cmap = font.getBestCmap()
        digit_widths = {font["hmtx"][cmap[ord(c)]][0] for c in "0123456789"}
        if len(digit_widths) != 1:
            raise ValueError(f"{style}: inconsistent digit widths {digit_widths}")
        if font["hmtx"][cmap[ord("i")]][0] >= font["hmtx"][cmap[ord("W")]][0]:
            raise ValueError(f"{style}: letters are not proportional")
        if not all(ord(c) in cmap for c in "АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдеёжзийклмнопрстуфхцчшщъыьэюя"):
            raise ValueError(f"{style}: missing Cyrillic glyphs")

        for record in font["name"].names:
            if record.nameID in (1, 3, 4, 6, 16, 21, 25):
                val = record.toUnicode()
                if record.nameID in (3, 6, 25):
                    val = val.replace("Inter", POSTSCRIPT_PREFIX)
                else:
                    val = val.replace("Inter", FAMILY)
                record.string = val.encode(record.getEncoding())

        font.recalcTimestamp = False
        out = out_dir / f"InterGrinSight-{style}.ttf"
        font.save(out)
        print(f"{out.name}: {out.stat().st_size // 1024} KB, digit_w={next(iter(digit_widths))}, sha256={digest[:12]}")


if __name__ == "__main__":
    build(Path(sys.argv[1]))
