//! Narrow allowlist for reads of an account's deposit address.

/// USDT has no implicit network. Other assets use their native network.
pub fn deposit_target(asset: &str, network: &str) -> bool {
    matches!(
        (asset, network),
        ("BTC" | "XMR" | "WOW", "")
            | ("USDT", "polygon" | "avalanche" | "bsc" | "ethereum" | "solana" | "tron")
    )
}

fn base58(address: &str) -> bool {
    address.bytes().all(|b| b.is_ascii_alphanumeric() && !matches!(b, b'0' | b'O' | b'I' | b'l'))
}

fn bitcoin(address: &str) -> bool {
    if address.starts_with(['1', '3']) {
        return (26..=35).contains(&address.len()) && base58(address);
    }
    // Native SegWit and Taproot. Mixed case is never valid Bech32.
    if !matches!(address.len(), 42 | 62)
        || (address.bytes().any(|b| b.is_ascii_lowercase())
            && address.bytes().any(|b| b.is_ascii_uppercase()))
    {
        return false;
    }
    let lower = address.to_ascii_lowercase();
    lower.strip_prefix("bc1").is_some_and(|data| {
        (data.starts_with('q') || (data.starts_with('p') && address.len() == 62))
            && data.bytes().all(|b| b"qpzry9x8gf2tvdw0s3jn54khce6mua7l".contains(&b))
    })
}

/// Format guard at both ends of the pipe. It does not establish ownership
/// or replace the sending wallet's checksum and network checks.
pub fn valid_deposit_address(asset: &str, network: &str, address: &str) -> bool {
    if !deposit_target(asset, network) || address.len() > 108 {
        return false;
    }
    match (asset, network) {
        ("BTC", "") => bitcoin(address),
        ("XMR", "") => {
            matches!(address.len(), 95 | 106) && address.starts_with(['4', '8']) && base58(address)
        }
        ("WOW", "") => {
            matches!(address.len(), 97 | 108) && address.starts_with('W') && base58(address)
        }
        ("USDT", "tron") => address.len() == 34 && address.starts_with('T') && base58(address),
        ("USDT", "solana") => {
            (32..=44).contains(&address.len()) && base58(address) && address.bytes().any(|b| b != b'1')
        }
        ("USDT", _) => address.strip_prefix("0x").is_some_and(|hex| {
            hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit()) && hex.bytes().any(|b| b != b'0')
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_coins_and_usdt_require_their_own_formats() {
        for (coin, network, address) in [
            ("BTC", "", format!("bc1q{}", "q".repeat(38))),
            ("XMR", "", format!("8{}", "a".repeat(94))),
            ("WOW", "", format!("Wo{}", "a".repeat(95))),
            ("USDT", "tron", format!("T{}", "a".repeat(33))),
            ("USDT", "solana", "a".repeat(44)),
            ("USDT", "polygon", format!("0x{}", "a".repeat(40))),
        ] {
            assert!(valid_deposit_address(coin, network, &address));
            for bad in ["".to_string(), format!(" {address}"), format!("{address}\n"), format!("pay:{address}")] {
                assert!(!valid_deposit_address(coin, network, &bad));
            }
        }
        let evm = format!("0x{}", "f".repeat(40));
        for network in ["ethereum", "polygon", "avalanche", "bsc"] {
            assert!(valid_deposit_address("USDT", network, &evm));
            assert!(!valid_deposit_address("USDT", network, &format!("0x{}", "0".repeat(40))));
        }
        for network in ["", "other", "tron", "solana", "polygon&network=bsc"] {
            assert!(!valid_deposit_address("USDT", network, &evm));
        }
        assert!(!valid_deposit_address("BTC", "", &format!("bc1q{}", "Q".repeat(38))));
        assert!(!valid_deposit_address("XMR", "", &format!("4{}", "0".repeat(94))));
        assert!(!deposit_target("GRIN", ""));
        assert!(!deposit_target("BTC", "polygon"));
    }
}
