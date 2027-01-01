# countries.bin

Which country an address range is registered in. Used by the wallet only on
this computer, to say roughly where the connected Grin nodes are. It asks no
service and sends no address anywhere.

- Source: IPFire Location database, <https://location.ipfire.org/>, in the form
  the Tor Project ships with its programs (`geoip`, `geoip6`).
- Made by the IPFire Project on 2 December 2026.
- Licence: Creative Commons Attribution-ShareAlike 4.0 International,
  <https://creativecommons.org/licenses/by-sa/4.0/>. This file, and no other
  part of GrinSight, is under that licence.
- Changed: ranges without a country left out, neighbouring ranges of one
  country joined, IPv6 kept to 64 bits, packed by `tools-geo/build.py`.

The names of the countries in `ui/rules/data/countries.txt` come from Unicode
CLDR (Unicode License v3). The outlines of the land there are drawn by hand
for GrinSight and are only a scheme.
