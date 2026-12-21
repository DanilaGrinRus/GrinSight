//! What the askers of this crate share: the certificate authorities.
include!("../../../transport/tls_provider.rs");

use rustls::RootCertStore;

/// The certificate authorities compiled into the program.
pub(crate) fn roots() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots
}
