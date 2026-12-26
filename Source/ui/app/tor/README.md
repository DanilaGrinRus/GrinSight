# Built-in Tor bridges

`pt_config.json` is the file of the same name from the official Tor Expert
Bundle 16.0.4 (`tor/pluggable_transports/pt_config.json`), unchanged: the
bridges Tor Browser itself offers as built-in. The window reads the lists
`bridges.obfs4` and `bridges.snowflake` from it and nothing else; the line
`pluggableTransports` is not used (the program for bridges is always the
`lyrebird` that stands next to the wallet's own programs).

The bundle is fetched and checked by `get-tor-bridge-programs.ps1`: its
SHA-256 against the published list, the list's signature against the key of
the Tor Browser developers (EF6E286DDA85EA2A4BA7DE684E2C6E8793298290).

`newer_bridges.json` goes before the bundle where it has a list of its own:

- `snowflake`: the bridges of the bundle with the domain fronts and STUN
  servers the Tor Project gave on 26.12.2026 at
  `bridges.torproject.org/moat/circumvention/map` (China) and `/builtin`;
- `meek`: the bridge of the bundle with its fingerprint. Arti takes no bridge
  without one, and the bundle does not name it. The fingerprint was learned with
  the bundle's own Tor on 26.12.2026; its SHA-1 is the hashed fingerprint of
  `UnredactedMeek1` in the public Tor directory (Onionoo).

To renew the lists, take the file from a newer bundle checked the same way
and put it here; the test `the_built_in_bridges_are_those_of_the_bundle`
names the size of the file and how many bridges of each kind it holds, and
has to be renewed with it. SHA-256 of this copy:
3f11d303c30191b3b1d382b9badd882d87fd87550d061f7d25a1b31226fc9b75
