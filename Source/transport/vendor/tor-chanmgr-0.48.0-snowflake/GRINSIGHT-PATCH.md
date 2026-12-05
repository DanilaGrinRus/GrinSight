# GrinSight patch to tor-chanmgr 0.48.0

The registry archive has SHA-256 `6d6086ead3951f0af897d593a33e1c9ed411e8b3d97d82da971ed08838382108`. Its source is `crates/tor-chanmgr` at commit `7c038125baef924a4bf287429c192c5af606f79c`. This directory includes the published source and normalized Cargo manifest, plus the upstream MIT and Apache-2.0 license texts at that commit. [Upstream source](https://gitlab.torproject.org/tpo/core/arti/-/tree/7c038125baef924a4bf287429c192c5af606f79c/crates/tor-chanmgr)

The production change is confined to `src/builder.rs`. When opening an outbound channel, check `ChannelMethod::Pluggable` and its exact transport name. For `snowflake`, allow 90 seconds for broker rendezvous, ICE, the proxied connection and the authenticated Tor channel handshake together. Direct connections keep the upstream limit of 5 seconds. Other PTs keep 10 seconds. The enclosing bootstrap deadline can expire earlier.

Upstream has no configuration option for this deadline in 0.48.0. Recheck the channel factory when upgrading Arti. Test a deliberately slow loopback PT with both the Grin node and the Nostr mailbox. A timeout or a missing Tor handshake must still produce an unsuccessful probe.
