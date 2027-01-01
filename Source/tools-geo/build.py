"""Makes the two files of the country page. Nothing is downloaded.

    py -3 tools-geo/build.py <folder with Tor's geoip and geoip6>

countries.bin: which country an address is registered in, for the chain
process. It is a smaller form of the IPFire Location database (CC BY-SA 4.0,
see chain/fly-chain/data/LICENSE-countries.md): unknown ranges are left out,
neighbours of one country are joined, IPv6 is kept to 64 bits.
countries.txt: names and a place on the drawing for the window. The places
and the outlines of the land are drawn by hand here and are only a scheme.
"""
import datetime
import ipaddress
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "ui/app/lang"))

# code latitude longitude, about the middle of the country
PLACES = """AD 42 1 AE 24 54 AF 34 66 AG 17 -62 AI 18 -63 AL 41 20 AM 40 45 AO -12 18 AQ -75 0 AR -35 -65 AS -14 -170 AT 47 14 AU -25 134 AW 12 -70 AX 60 20 AZ 40 48
BA 44 18 BB 13 -59 BD 24 90 BE 51 4 BF 12 -2 BG 43 25 BH 26 50 BI -3 30 BJ 9 2 BL 18 -63 BM 32 -65 BN 5 115 BO -17 -65 BQ 12 -68 BR -10 -52 BS 24 -76 BT 27 90 BV -54 3 BW -22 24 BY 53 28 BZ 17 -89
CA 56 -106 CC -12 97 CD -3 24 CF 7 21 CG -1 15 CH 47 8 CI 8 -6 CK -21 -160 CL -32 -71 CM 6 12 CN 35 104 CO 4 -73 CR 10 -84 CU 22 -79 CV 16 -24 CW 12 -69 CX -10 106 CY 35 33 CZ 50 15
DE 51 10 DJ 12 43 DK 56 10 DM 15 -61 DO 19 -70 DZ 28 3 EC -1 -78 EE 59 26 EG 27 30 EH 25 -13 ER 15 39 ES 40 -4 ET 9 40 FI 64 26 FJ -18 178 FK -52 -60 FM 7 158 FO 62 -7 FR 47 2
GA -1 12 GB 54 -2 GD 12 -62 GE 42 44 GF 4 -53 GG 49 -3 GH 8 -1 GI 36 -5 GL 72 -41 GM 13 -15 GN 10 -11 GP 16 -62 GQ 2 10 GR 39 22 GS -54 -37 GT 16 -90 GU 13 145 GW 12 -15 GY 5 -59
HK 22 114 HM -53 73 HN 15 -86 HR 45 16 HT 19 -72 HU 47 19 ID -2 118 IE 53 -8 IL 31 35 IM 54 -4 IN 22 79 IO -6 72 IQ 33 44 IR 32 54 IS 65 -19 IT 43 12 JE 49 -2 JM 18 -77 JO 31 36 JP 36 138
KE 0 38 KG 41 75 KH 13 105 KI 1 173 KM -12 43 KN 17 -63 KP 40 127 KR 36 128 KW 29 48 KY 19 -81 KZ 48 67 LA 18 103 LB 34 36 LC 14 -61 LI 47 9 LK 8 81 LR 6 -9 LS -30 28 LT 55 24 LU 50 6 LV 57 25 LY 27 17
MA 32 -6 MC 44 7 MD 47 29 ME 43 19 MF 18 -63 MG -19 47 MH 7 171 MK 42 22 ML 17 -4 MM 21 96 MN 47 104 MO 22 113 MP 15 146 MQ 15 -61 MR 20 -11 MS 17 -62 MT 36 14 MU -20 58 MV 3 73 MW -13 34 MX 23 -102 MY 4 102 MZ -18 35
NA -22 17 NC -21 165 NE 17 9 NF -29 168 NG 9 8 NI 13 -85 NL 52 5 NO 62 10 NP 28 84 NR -1 167 NU -19 -170 NZ -41 174 OM 21 57 PA 9 -80 PE -9 -75 PF -17 -149 PG -6 144 PH 13 122 PK 30 70 PL 52 19 PM 47 -56 PN -24 -128 PR 18 -66 PS 32 35 PT 39 -8 PW 7 134 PY -23 -58
QA 25 51 RE -21 55 RO 46 25 RS 44 21 RU 60 90 RW -2 30 SA 24 45 SB -9 160 SC -4 55 SD 15 30 SE 62 15 SG 1 104 SH -16 -6 SI 46 15 SJ 78 16 SK 49 20 SL 8 -12 SM 44 12 SN 14 -14 SO 5 46 SR 4 -56 SS 7 30 ST 0 7 SV 14 -89 SX 18 -63 SY 35 38 SZ -26 31
TC 22 -72 TD 15 19 TF -49 69 TG 8 1 TH 15 101 TJ 39 71 TK -9 -172 TL -9 126 TM 39 59 TN 34 9 TO -21 -175 TR 39 35 TT 11 -61 TV -7 177 TW 24 121 TZ -6 35 UA 49 32 UG 1 32 UM 19 167 US 39 -98 UY -33 -56 UZ 41 64
VA 42 12 VC 13 -61 VE 7 -66 VG 18 -64 VI 18 -65 VN 16 108 VU -16 167 WF -13 -176 WS -14 -172 XK 43 21 YE 15 48 YT -13 45 ZA -29 25 ZM -14 28 ZW -19 30"""

# longitude latitude: rough outlines, enough to know the continents
LAND = [
    "-168 66 -156 71 -128 70 -110 68 -95 72 -82 69 -94 60 -92 57 -80 52 -78 60 -74 62 -65 59 -56 52 -65 47 -70 43 -75 38 -81 31 -80 26 -83 30 -90 30 -97 27 -97 21 -94 18 -88 21 -88 16 -83 14 -83 9 -78 9 -80 7 -86 11 -95 15 -105 20 -113 30 -118 34 -124 41 -124 48 -133 55 -146 61 -158 57 -165 61",
    "-73 78 -60 82 -35 83 -20 78 -22 70 -40 65 -45 60 -52 65 -56 74", "-105 73 -90 75 -80 73 -62 66 -72 64 -80 70 -95 72", "-24 65 -15 66 -14 64 -22 63",
    "-78 8 -72 12 -62 10 -52 5 -50 0 -36 -6 -39 -14 -48 -26 -58 -35 -62 -40 -68 -48 -68 -55 -74 -51 -73 -38 -70 -20 -76 -14 -81 -5 -79 2",
    "-9 43 -2 43 -1 46 -5 48 2 51 8 54 8 57 12 54 20 54 24 58 30 60 22 60 22 64 26 66 18 63 17 57 12 56 7 58 5 62 15 69 28 71 41 67 44 66 54 69 68 69 72 73 85 74 105 78 113 74 140 73 160 70 180 69 178 65 164 60 162 54 157 51 156 58 148 59 138 54 141 52 135 43 128 39 129 35 126 37 122 40 118 38 122 32 119 25 110 20 106 18 109 12 105 9 101 13 104 2 101 3 98 9 97 17 91 22 86 20 80 13 77 8 73 17 70 22 66 25 57 27 51 28 56 24 59 22 52 16 43 13 35 28 36 36 28 36 26 40 40 41 38 47 30 46 28 41 23 37 20 41 13 46 18 40 16 38 8 44 3 43 -1 37 -9 37",
    "-6 50 2 51 0 53 -2 57 -5 58 -5 54", "-10 52 -6 52 -6 55 -10 54", "-6 36 10 37 11 33 20 31 32 31 37 21 43 12 51 12 47 4 40 -3 40 -15 35 -20 35 -24 32 -29 26 -34 18 -34 12 -18 13 -6 9 1 8 4 -4 5 -8 4 -13 9 -17 15 -16 21 -10 29",
    "44 -16 50 -15 47 -25 44 -23", "114 -22 122 -18 130 -12 136 -12 137 -16 141 -17 143 -11 153 -26 150 -37 141 -38 135 -34 131 -32 116 -35 114 -28", "145 -41 148 -41 147 -43",
    "173 -35 178 -38 175 -41 168 -46 167 -45 173 -40", "96 5 105 -5 105 -6 97 3", "106 -6 114 -7 114 -8 106 -7", "109 1 117 6 118 1 115 -4 110 -3", "119 1 124 1 121 -1 122 -5 120 -5", "131 -1 141 -3 147 -6 150 -10 140 -8 134 -4",
    "120 18 122 18 125 11 126 7 122 7 121 13", "130 32 135 34 140 35 142 39 141 41 137 37 131 34", "140 42 145 44 142 45", "80 9 82 7 80 6", "-84 22 -75 20 -77 20 -83 22", "-74 20 -69 19 -72 18",
]
WIDTH, HEIGHT, STEP = 360, 150, 4.5


def place(lat, lon):
    return lon + 180, 84 - lat  # the scheme shows 84 north to 66 south


def inside(points, x, y):
    hit = False
    for (x1, y1), (x2, y2) in zip(points, points[1:] + points[:1]):
        if (y1 > y) != (y2 > y) and x < (x2 - x1) * (y - y1) / (y2 - y1) + x1:
            hit = not hit
    return hit


def land():
    shapes = []
    for text in LAND:
        n = [float(v) for v in text.split()]
        shapes.append([place(lat, lon) for lon, lat in zip(n[::2], n[1::2])])
    out, y, row = [], STEP / 2, 0
    while y < HEIGHT:
        x = STEP / 2 + (STEP / 2 if row % 2 else 0)
        while x < WIDTH:
            if any(inside(s, x, y) for s in shapes):
                out.append(f"M{x - 1.4:.1f} {y - .8:.1f}l1.4 -.8l1.4 .8v1.6l-1.4 .8l-1.4 -.8z")
            x += STEP
        y += STEP * .866
        row += 1
    return "".join(out)


def varint(n):
    out = bytearray()
    while n > 127:
        out.append(n & 127 | 128)
        n >>= 7
    return bytes(out + bytes([n]))


def ranges(path, short):
    for line in path.read_text("ascii").splitlines():
        if line.startswith("#") or not line:
            continue
        first, last, code = line.split(",")
        if code == "??":
            continue
        code = {"UK": "GB", "SU": "RU"}.get(code, code)
        if short:
            first, last = int(ipaddress.IPv6Address(first)) >> 64, int(ipaddress.IPv6Address(last)) >> 64
        yield int(first), int(last), code


def packed(path, short, codes):
    out, at, held, count = bytearray(), 0, None, 0

    def put(one):
        nonlocal at, count
        first, last, code = one
        out.extend(varint(first - at) + varint(last - first) + varint(codes.index(code)))
        at, count = last + 1, count + 1

    for first, last, code in ranges(path, short):
        if held and first <= held[1]:
            first = held[1] + 1  # two parts of one /64
            if first > last:
                continue
        if held and held[2] == code and first == held[1] + 1:
            held = (held[0], last, code)
            continue
        if held:
            put(held)
        held = (first, last, code)
    put(held)
    return varint(count) + varint(len(out)) + bytes(out)


def main(folder):
    v4, v6 = folder / "geoip", folder / "geoip6"
    made = re.search(r"# Generated: \w+, (\d+ \w+ \d+)", v4.read_text("ascii")[:2000]).group(1)
    date = datetime.datetime.strptime(made, "%d %b %Y").strftime("%Y-%m-%d")
    words = PLACES.split()
    places = {code: place(float(lat), float(lon)) for code, lat, lon in zip(words[::3], words[1::3], words[2::3])}
    seen = {code for path, short in ((v4, False), (v6, True)) for *_, code in ranges(path, short)}
    codes = sorted(seen & places.keys())
    print("without a country:", sorted(seen - places.keys()))
    for path in (v4, v6):
        if "CC BY-SA 4.0" not in path.read_text("ascii")[:2000]:
            raise SystemExit("another licence")

    def known(path, short):
        return packed_known(path, short, codes)

    def packed_known(path, short, codes):
        global ranges
        whole = ranges
        ranges = lambda p, s: (r for r in whole(p, s) if r[2] in places)
        try:
            return packed(path, short, codes)
        finally:
            ranges = whole

    data = b"GSGEO1\n" + date.encode() + bytes([len(codes)]) + "".join(codes).encode() + known(v4, False) + known(v6, True)
    (ROOT / "chain/fly-chain/data/countries.bin").write_bytes(data)

    from check_catalogues import font_signs
    signs = font_signs(ROOT / "ui/app/fonts/WalletCJK.otf")
    with tempfile.TemporaryDirectory() as temporary:
        asked = Path(temporary) / "codes.txt"
        asked.write_text("\n".join(codes), "ascii")
        made = subprocess.run(["node", str(Path(__file__).with_name("names.mjs")), str(asked)], capture_output=True, text=True, encoding="utf8", check=True).stdout
    lines, english = [f"{WIDTH}|{HEIGHT}|{land()}"], 0
    for line in made.strip().splitlines():
        code, *names = line.split("|")
        names[0] = names[0] or code
        for i, name in enumerate(names):
            # a sign the window's font does not have would leave a gap
            if not name or any(ord(c) >= 0x2E80 and ord(c) not in signs for c in name):
                names[i], english = names[0], english + 1
        x, y = places[code]
        lines.append("|".join([code, f"{x:g}", f"{y:g}", *names]))
    (ROOT / "ui/rules/data/countries.txt").write_text("\n".join(lines) + "\n", "utf8", newline="\n")
    print(date, len(codes), "countries,", len(data), "bytes of ranges,", sum(len(l) for l in lines), "of names,", english, "names left in English")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
