"""Generate the bundled static faces from google/fonts ofl/onest/Onest[wght].ttf.
Run with Python and fonttools 4.61.1, passing the original TTF as the only argument.
No system font installation or generator dependency is needed to build the app.
"""

import hashlib
import sys
from pathlib import Path

from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

SOURCE_SHA256 = "966c5c29b4755da84b6854d5c21dd4eaa2420225d0e9874de602de176d4a9f31"
FAMILY = "Onest GrinSight"


def build(source):
    if hashlib.sha256(source.read_bytes()).hexdigest() != SOURCE_SHA256:
        raise ValueError("unexpected Onest source")
    original = TTFont(source, recalcTimestamp=False)
    for weight, style in [(400, "Regular"), (500, "Medium"), (600, "SemiBold"), (700, "Bold")]:
        font = instantiateVariableFont(original, {"wght": weight}, updateFontNames=True)
        # Slint has no tnum selector. Use Onest's own tabular glyphs even on
        # renderers without OpenType feature selection. Keep letters proportional.
        original_map = font.getBestCmap().copy()
        for table in font["cmap"].tables:
            if table.isUnicode() and table.format != 14:
                for char in "0123456789.,:":
                    key = ord(char)
                    if key in table.cmap:
                        tabular = original_map[key] + ".tf"
                        if tabular not in font['hmtx'].metrics:
                            raise ValueError(tabular)
                        table.cmap[key] = tabular
        cmap = font.getBestCmap()
        if len({font["hmtx"][cmap[ord(c)]][0] for c in "0123456789"}) != 1:
            raise ValueError("inconsistent digit widths")
        # Keep this variant distinct from any Onest installed by the user.
        for record in font["name"].names:
            if record.nameID in (1, 3, 4, 6, 16, 21, 25):
                value = record.toUnicode().replace("Onest", "OnestGrinSight" if record.nameID in (3, 6, 25) else FAMILY)
                record.string = value.encode(record.getEncoding())
        font.recalcTimestamp = False
        font.save(Path(__file__).with_name(f"Onest-{style}.ttf"))


if __name__ == "__main__":
    build(Path(sys.argv[1]))
