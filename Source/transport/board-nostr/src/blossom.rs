//! Public NIP-99 photos. Upload only to the chosen host. Downloads may
//! follow one digest-bound redirect to that service's built-in CDN.
//! The caller checks it against the local allowlist, never against a feed URL.
//! No account, contact, payment or listing key goes into a storage request.
use fly_paycore_board_pipe::{valid_photo_host, Photo, MAX_PHOTO_BYTES};
use fly_tor::SharedTor;
use sha2::{Digest, Sha256};

#[cfg(not(feature = "loopback-test"))]
mod https;
#[cfg(feature = "loopback-test")]
mod offline;

fn digest(data: &[u8]) -> String {
    crate::listing::hex(&Sha256::digest(data))
}

// The UI decodes and re-encodes a still JPEG. Check transport framing here too.
fn jpeg(data: &[u8]) -> bool {
    data.len() <= MAX_PHOTO_BYTES && data.starts_with(&[0xff, 0xd8, 0xff]) && data.ends_with(&[0xff, 0xd9])
}

pub(crate) async fn upload(tor: Option<&SharedTor>, host: &str, data: &[u8]) -> Option<Photo> {
    if !valid_photo_host(host) || !jpeg(data) {
        return None;
    }
    let photo = Photo {
        host: host.to_owned(),
        sha256: digest(data),
    };
    #[cfg(not(feature = "loopback-test"))]
    https::put(tor, &photo, data).await?;
    #[cfg(feature = "loopback-test")]
    offline::put(tor, &photo, data)?;
    Some(photo)
}

pub(crate) async fn download(tor: Option<&SharedTor>, photo: &Photo) -> Option<Vec<u8>> {
    if !photo.valid() {
        return None;
    }
    #[cfg(not(feature = "loopback-test"))]
    let data = https::get(tor, photo).await?;
    #[cfg(feature = "loopback-test")]
    let data = offline::get(tor, photo)?;
    (jpeg(&data) && digest(&data) == photo.sha256).then_some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_bad_inputs_before_connecting() {
        let data = &[0xff, 0xd8, 0xff, 1, 0xff, 0xd9];
        let host = "photos.example.org";
        assert!(upload(None, "example.org:443", data).await.is_none());
        assert!(upload(None, host, b"not a photo").await.is_none());
        let mut oversized = data.to_vec();
        oversized.resize(MAX_PHOTO_BYTES, 0);
        oversized.extend_from_slice(data);
        assert!(!jpeg(&oversized));
        let photo = Photo {
            host: host.into(),
            sha256: "../elsewhere".into(),
        };
        assert!(download(None, &photo).await.is_none());
    }

    #[cfg(feature = "loopback-test")]
    #[tokio::test]
    async fn storage_is_scoped_to_the_host_and_the_hash() -> Result<(), std::io::Error> {
        let data = &[0xff, 0xd8, 0xff, 1, 0xff, 0xd9];
        let mut photo = upload(None, "photos.example.org", data)
            .await
            .ok_or_else(|| std::io::Error::other("missing local photo"))?;
        assert_eq!(download(None, &photo).await.as_deref(), Some(data.as_slice()));
        photo.host = "other.example.org".into();
        assert!(download(None, &photo).await.is_none());
        photo.host = "photos.example.org".into();
        photo.sha256 = "00".repeat(32);
        assert!(download(None, &photo).await.is_none());
        // A storage response with valid JPEG markers but the wrong digest
        // must be discarded before returning the buffer to the host.
        assert!(offline::put(None, &photo, data).is_some());
        assert!(download(None, &photo).await.is_none());
        Ok(())
    }
}
