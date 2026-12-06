#!/usr/bin/env python3
"""K204 regressions, exercised only against local test fixtures."""

import argparse

from header_proofs_probe import run_case


CLI = ['--test', 'probe_cli']
NETWORK = ['--features', 'test-net', '--test', 'old']
SYNC = 'standard_wallet_sync_ignores_unsolicited_header_proofs'
CONNECT = 'Peer::connect_to(conn, Capabilities::UNKNOWN, Difficulty::from_num(work), nowhere, PeerAddr(addr), &handshake, adapter)'
CONNECT_RESULT = CONNECT + '\n                        .map(Arc::new)\n                        .map_err(|e| handshake_error(&e).to_string())'

# This deliberate regression can send only to the local peer used by the test.
REQUEST_AFTER_HANDSHAKE = '''let mut wire = conn.try_clone().map_err(|e| e.to_string())?;
                    let peer = Peer::connect_to(conn, Capabilities::UNKNOWN, Difficulty::from_num(work), nowhere, PeerAddr(addr), &handshake, adapter)
                        .map_err(|e| handshake_error(&e).to_string())?;
                    if addr.ip().is_loopback() {
                        use grin_core::ser;
                        use grin_p2p::msg::{GetHeaderProofs, MsgHeader, Type};
                        let request = GetHeaderProofs { anchor: Hash::from_vec(&[0; 32]), heights: vec![1] };
                        let version = peer.info.version;
                        let body = ser::ser_vec(&request, version).map_err(|e| e.to_string())?;
                        let size = u64::try_from(body.len()).map_err(|e| e.to_string())?;
                        let mut frame = ser::ser_vec(&MsgHeader::new(Type::GetHeaderProofs, size), version)
                            .map_err(|e| e.to_string())?;
                        frame.extend(body);
                        std::io::Write::write_all(&mut wire, &frame).map_err(|e| e.to_string())?;
                    }
                    Ok(Arc::new(peer))'''

CASES = [
    (CLI, ('Cargo.toml', 'header_proofs_are_opt_in', 'network proof diagnostic is enabled by default',
           'default = ["history-proof"]', 'default = ["history-proof", "header-proofs-probe"]')),
    (NETWORK, ('src/node.rs', SYNC, 'wallet sends a header-proof request after handshake',
               CONNECT_RESULT, REQUEST_AFTER_HANDSHAKE)),
    (NETWORK, ('src/node.rs', SYNC, 'wallet advertises HEADER_PROOF_HIST in Hand',
               CONNECT, CONNECT.replace('Capabilities::UNKNOWN', 'Capabilities::HEADER_PROOF_HIST'))),
    (NETWORK, ('tests/kit/mod.rs', SYNC, 'the session is lost after the unsolicited messages',
               '    traffic.pair_sent.store(true, Ordering::Relaxed);',
               '    traffic.pair_sent.store(true, Ordering::Relaxed);\n'
               '    wallet.shutdown(Shutdown::Both).checked()?;')),
    (CLI, ('src/main.rs', 'the_disabled_probe_exits_before_network_or_storage',
           'disabled command exits successfully',
           'fn run_proofs(_: &[String]) -> ExitCode {\n    eprintln!("{PROOFS_HELP}");\n    ExitCode::from(2)',
           'fn run_proofs(_: &[String]) -> ExitCode {\n    eprintln!("{PROOFS_HELP}");\n    ExitCode::SUCCESS')),
]


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check-anchors', action='store_true')
    args = parser.parse_args()
    passed = sum(run_case(case, check_anchors=args.check_anchors, cargo_args=options)
                 for options, case in CASES)
    message = 'anchors found' if args.check_anchors else 'breakages caught'
    print(f'{message}: {passed}/{len(CASES)}', flush=True)
    raise SystemExit(int(passed != len(CASES)))
