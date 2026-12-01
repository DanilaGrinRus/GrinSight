#!/usr/bin/env python3
"""Run the fixed-address regression against four deliberate derivation changes.

Use an isolated checkout with verified offline Cargo sources.
"""

import argparse
from pathlib import Path

from mut81 import run_case
from mut85 import targeted_test


SOURCE = "paycore/host/src/other_coins.rs"
VECTOR = "other_coins::tests::the_z7_words_derive_the_two_fixed_public_addresses"

STANDARD = """    let path = TRON_PATH.parse().map_err(|_| unavailable())?;
    let leaf = bip32::XPrv::derive_from_path(seed, &path).map_err(|_| unavailable())?;
    let raw = Zeroizing::new(leaf.to_bytes());
    SecretKey::from_slice(raw.as_ref()).map_err(|_| unavailable())"""
GRIN = """    use grin_keychain::extkey_bip32::{BIP32GrinHasher, ChildNumber, ExtendedPrivKey};
    let _ = TRON_PATH;
    let secp = grin_util::secp::Secp256k1::new();
    let mut hasher = BIP32GrinHasher::new(false);
    let path = [
        ChildNumber::from_hardened_idx(44),
        ChildNumber::from_hardened_idx(195),
        ChildNumber::from_hardened_idx(0),
        ChildNumber::from_normal_idx(0),
        ChildNumber::from_normal_idx(0),
    ];
    let root = ExtendedPrivKey::new_master(&secp, &mut hasher, seed)
        .map_err(|_| unavailable())?;
    let leaf = root.derive_priv(&secp, &mut hasher, &path).map_err(|_| unavailable())?;
    SecretKey::from_slice(&leaf.secret_key.0).map_err(|_| unavailable())"""

CASES = [
    ("wrong fixed index", 'const TRON_PATH: &str = "m/44\'/195\'/0\'/0/0";',
     'const TRON_PATH: &str = "m/44\'/195\'/0\'/0/1";'),
    ("ed25519 instead of secp256k1", "    tron_encode(coordinates)",
     "    let _ = coordinates;\n"
     "    let raw = Zeroizing::new(<[u8; 32]>::from(leaf.to_bytes()));\n"
     "    let key = SigningKey::from_bytes(&raw);\n"
     "    tron_encode(&key.verifying_key().to_bytes())"),
    ("wrong TRON prefix", "const TRON_PREFIX: u8 = 0x41;", "const TRON_PREFIX: u8 = 0x42;"),
    ("Grin hasher instead of Bitcoin seed", STANDARD, GRIN),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check-anchors", action="store_true")
    mode.add_argument("--regressions", action="store_true")
    parser.add_argument("--vendor", type=Path)
    args = parser.parse_args()
    options = ["--lib", "--features", "exchange-orkoswap"]
    if args.vendor:
        path = args.vendor.resolve().as_posix()
        options.extend(["--config", f'source.core-vendored.directory="{path}"'])
    test = ("paycore/host", options, VECTOR)
    if args.regressions:
        return int(not targeted_test(test))
    passed = sum(run_case(test, name, [(SOURCE, before, after)], args.check_anchors)
                 for name, before, after in CASES)
    label = "unique anchors" if args.check_anchors else "derivation mutations detected"
    print(f"{label}: {passed}/{len(CASES)}", flush=True)
    return int(passed != len(CASES))


if __name__ == "__main__":
    raise SystemExit(main())
