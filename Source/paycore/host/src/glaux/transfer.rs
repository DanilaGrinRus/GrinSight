//! Logical listener settings and communication keys only. No directory paths,
//! previous permission to connect directly, issued invitations or storage key.
use super::*;
use crate::glaux_transport::{snapshot_keys, valid_destination};
use zeroize::{Zeroize, Zeroizing};

const INVALID: &str = "invalid:glaux";

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct PrivateHex(String);

impl Drop for PrivateHex {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl PrivateHex {
    fn decode(&self) -> Result<Zeroizing<Vec<u8>>, String> {
        if self.0.len() > 8192
            || !self.0.len().is_multiple_of(2)
            || self
                .0
                .bytes()
                .any(|b| !b.is_ascii_hexdigit() || b.is_ascii_uppercase())
        {
            return Err(INVALID.into());
        }
        let mut bytes = Zeroizing::new(vec![0; self.0.len() / 2]);
        ::hex::decode_to_slice(&self.0, bytes.as_mut_slice()).map_err(|_| INVALID)?;
        Ok(bytes)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GlauxSnapshot {
    signing_ed25519: PrivateHex,
    encryption_x25519: PrivateHex,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    i2p_destination: Option<PrivateHex>,
    listener: Listener,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Listener {
    enabled: bool,
    route: Route,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    listen: Option<SocketAddr>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    advertise: Option<SocketAddr>,
    auto: bool,
    stun: Vec<String>,
}

impl GlauxSnapshot {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let ready = |key: &PrivateHex| {
            key.0.len() == 64 && key.decode().is_ok_and(|b| b.iter().any(|&n| n != 0))
        };
        if !ready(&self.signing_ed25519)
            || !ready(&self.encryption_x25519)
            || self.signing_ed25519.0 == self.encryption_x25519.0
            || self
                .i2p_destination
                .as_ref()
                .is_some_and(|k| !k.decode().is_ok_and(|raw| valid_destination(&raw)))
        {
            return Err(INVALID.into());
        }
        let s = &self.listener;
        let bad_address = |a: SocketAddr| a.port() == 0 || a.ip().is_multicast();
        if s.listen.is_some_and(bad_address)
            || s.advertise
                .is_some_and(|a| bad_address(a) || a.ip().is_unspecified())
            || (s.route == Route::I2p && (s.listen.is_some() || s.advertise.is_some() || s.auto))
            || (s.enabled
                && s.route != Route::I2p
                && (s.listen.is_none() || (!s.auto && s.advertise.is_none())))
            || s.stun.len() > 3
            || s.stun.iter().any(|server| {
                server.len() > 100
                    || !server.is_ascii()
                    || server.chars().any(char::is_control)
                    || !server.rsplit_once(':').is_some_and(|(host, port)| {
                        !host.is_empty() && port.parse::<u16>().is_ok_and(|p| p != 0)
                    })
            })
        {
            return Err(INVALID.into());
        }
        Ok(())
    }
}

pub(crate) fn transfer_snapshot(root: &[u8; 32], dir: &Path) -> Result<GlauxSnapshot, String> {
    match fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Ok(meta) if meta.is_dir() => {}
        _ => return Err(INVALID.into()),
    }
    match fs::symlink_metadata(dir.join(CONFIG)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Ok(meta) if meta.is_file() => {}
        _ => return Err(INVALID.into()),
    }
    let s = load(dir).map_err(|_| INVALID)?;
    let keys = snapshot_keys(root, dir)?;
    let snapshot = GlauxSnapshot {
        signing_ed25519: PrivateHex(::hex::encode(keys.signing.as_slice())),
        encryption_x25519: PrivateHex(::hex::encode(keys.encryption.as_slice())),
        i2p_destination: keys
            .destination
            .map(|d| PrivateHex(::hex::encode(d.as_slice()))),
        listener: Listener {
            enabled: s.enabled,
            route: s.route,
            listen: s.listen,
            advertise: s.advertise,
            auto: s.auto,
            stun: s.stun.unwrap_or_default(),
        },
    };
    snapshot.validate()?;
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_listener_excludes_grants_and_rejects_unknown_fields(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let root = [208; 32];
        let empty = transfer_snapshot(&root, dir)?;
        assert!(empty.i2p_destination.is_none());
        assert_eq!(fs::read_dir(dir)?.count(), 0);
        fs::write(
            dir.join(CONFIG),
            br#"{"enabled":true,"listen":"0.0.0.0:7710","auto":true,"beside_tor":true}"#,
        )?;
        let exported = serde_json::to_string(&transfer_snapshot(&root, dir)?)?;
        for forbidden in ["beside_tor", "storage_key", "issued", &::hex::encode(root)] {
            assert!(!exported.contains(forbidden));
        }
        let mut parsed: GlauxSnapshot = serde_json::from_str(&exported)?;
        parsed.validate()?;
        assert!(parsed.listener.auto);
        parsed.i2p_destination = Some(PrivateHex("00".into()));
        assert!(parsed.validate().is_err());
        let altered = exported.replace("\"auto\":true", "\"auto\":true,\"beside_tor\":true");
        assert!(serde_json::from_str::<GlauxSnapshot>(&altered).is_err());
        fs::write(dir.join(CONFIG), b"{")?;
        assert!(transfer_snapshot(&root, dir).is_err());
        Ok(())
    }
}
