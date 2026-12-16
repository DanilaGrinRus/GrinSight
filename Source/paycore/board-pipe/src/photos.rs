//! The public reference is deliberately narrower than an arbitrary URL.
use serde::{Deserialize, Serialize};

pub const MAX_PHOTOS: usize = 5;
pub const MAX_PHOTO_BYTES: usize = 112 * 1024;
pub const PHOTO_HOSTS: [&str; 2] = ["blossom.nostr.build", "blossom.primal.net"];

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Photo {
    pub host: String,
    pub sha256: String,
}

pub fn valid_photo_host(host: &str) -> bool {
    host.len() <= 96
        && !crate::has_wallet_reference(host)
        && !host.contains("nsec1")
        && host.contains('.')
        && host.rsplit('.').next().is_some_and(|tld| {
            (2..=63).contains(&tld.len())
                && tld.bytes().all(|b| b.is_ascii_lowercase())
                && !matches!(
                    tld,
                    "local"
                        | "localhost"
                        | "internal"
                        | "onion"
                        | "invalid"
                        | "arpa"
                        | "test"
                        | "lan"
                        | "home"
                )
        })
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

impl Photo {
    pub fn valid(&self) -> bool {
        valid_photo_host(&self.host)
            && self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }

    pub fn url(&self) -> String {
        format!("https://{}/{}.jpg", self.host, self.sha256)
    }

    pub fn parse(url: &str) -> Option<Self> {
        let (host, hash) = url
            .strip_prefix("https://")?
            .strip_suffix(".jpg")?
            .split_once('/')?;
        let photo = Self {
            host: host.to_owned(),
            sha256: hash.to_owned(),
        };
        photo.valid().then_some(photo)
    }
}

pub fn valid_photos(photos: &[Photo]) -> bool {
    photos.len() <= MAX_PHOTOS
        && photos.iter().enumerate().all(|(i, p)| {
            p.valid()
                && !photos
                    .iter()
                    .take(i)
                    .any(|previous| previous.sha256 == p.sha256)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_urls_only_and_no_duplicate_photos() {
        let photo = Photo {
            host: PHOTO_HOSTS[0].into(),
            sha256: "12".repeat(32),
        };
        assert_eq!(Photo::parse(&photo.url()), Some(photo.clone()));
        assert!(Photo::parse(&format!("{}?tracking", photo.url())).is_none());
        assert!(!valid_photos(&[photo.clone(), photo]));
        for s in [
            "",
            "example",
            "a.lan",
            "127.0.0.1",
            "0x7f000001",
            "a.com:80",
            "a..com",
            "a@b.org",
            "a.com/path.com",
            "host.local",
            "x.onion",
            "b.org.",
            "a.localhost",
        ] {
            assert!(!valid_photo_host(s), "{s}");
        }
    }

    #[test]
    fn old_draft_omits_new_fields() -> Result<(), serde_json::Error> {
        let d: crate::Draft =
            serde_json::from_str(r#"{"title":"t","text":"x","category":"sell"}"#)?;
        assert!(d.photos.is_empty());
        assert!(serde_json::to_value(d)?.get("photos").is_none());
        Ok(())
    }
}
