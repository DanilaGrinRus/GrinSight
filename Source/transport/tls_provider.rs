// Keep the same provider in standalone tools, mobile builds and Tor helpers.
// Review this decision when upgrading rustls or changing the platform set.
#[expect(
    deprecated,
    reason = "rustls 0.23.49 marks ring as classical-only. No post-quantum TLS is claimed."
)]
pub(crate) fn tls_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}
