"""Check the three Slint palettes against opaque cards and backdrop stops."""
import re
from pathlib import Path


def luminance(rgb):
    def linear(c):
        value = c / 255
        return value / 12.92 if value <= .04045 else ((value + .055) / 1.055) ** 2.4

    return sum(linear(c) * w for c, w in zip(bytes.fromhex(rgb), (.2126, .7152, .0722)))


def contrast(a, b):
    light, dark = sorted((luminance(a), luminance(b)), reverse=True)
    return (light + .05) / (dark + .05)


def main():
    source = (Path(__file__).resolve().parents[1] / "ui/app/ui/theme.slint").read_text("utf-8")
    states = dict(re.findall(r"(state-alert|state-ok|state-busy|failure|outgoing): #([\da-fA-F]{6});", source))
    assert len(states) == 5 and states["state-alert"] == "FF8A3D"
    assert 'caution: "!  "' in source
    palettes = re.findall(r"return \{\s*(bg: [^}]+)\};", source)
    assert len(palettes) == 3
    for body in palettes:
        palette = dict(re.findall(r"(\w+): #([\da-fA-F]{6})", body))
        stops = [palette[k] for k in ("card", "low", "high", "bg")]
        # Relative luminance is convex along a segment in sRGB. For light
        # foregrounds the brightest endpoint gives the lowest contrast.
        if palette["bg"] == "0e1723":
            stops.extend(["11353a", "101e2e", "151a2c", "2d2549"])
        if palette["bg"] == "0a171b":
            stops.append("0b1822")
        inks = {k: palette[k] for k in ("text", "muted", "accent")}
        ratios = {k: min(contrast(fg, bg) for bg in stops) for k, fg in (inks | states).items()}
        ratios["primary"] = contrast(palette["ink"], palette["accent"])
        print(palette["card"], *(f"{k}={r:.2f}" for k, r in ratios.items()))
        if min(ratios.values()) < 4.5:
            raise SystemExit("Insufficient foreground contrast")


if __name__ == "__main__":
    main()
