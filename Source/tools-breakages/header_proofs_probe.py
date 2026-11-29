#!/usr/bin/env python3
"""Reconstruct the 12 proof and six sampling breakages documented in §16.

Run in a disposable checkout. The tests use local fixtures only. A build
failure, a timeout, or a test that did not run is not a caught breakage.
"""

import argparse
import os
from pathlib import Path
import subprocess


CHAIN = Path(__file__).resolve().parents[1] / 'chain' / 'fly-chain'
PROBE = 'src/probe.rs'
CLI = 'src/main.rs'
PREDECESSORS = 'probe::tests::heights_come_with_their_predecessors'
SPREAD = 'probe::tests::heights_are_spread_over_the_stretch'
CHECK = 'a_proof_is_not_believed_beyond_what_it_shows'
ASK = 'header_proofs_are_asked_for_and_checked'
CAPABILITY = 'a_node_with_bent_proofs_is_caught'
DRAW = 'probe::tests::a_sample_is_drawn_in_runs_of_three'
NET_SAMPLE = 'a_sample_over_the_history_is_asked_for_and_checked'

PROOFS = [
    (PROBE, PREDECESSORS, 'an older predecessor is omitted',
     'heights.extend([top.checked_sub(2)?, top.checked_sub(1)?, *top]);',
     'heights.extend([top.checked_sub(1)?, *top]);'),
    (PROBE, PREDECESSORS, 'overlapping runs repeat heights',
     '    heights.dedup();\n', ''),
    (PROBE, PREDECESSORS, 'a request can exceed the peer limit',
     'heights.len() <= usize::from(MAX_HEADER_PROOF_ITEMS)',
     'heights.len() <= usize::from(MAX_HEADER_PROOF_ITEMS).saturating_add(3)'),
    (PROBE, SPREAD, 'spread leaves no room for two predecessors',
     'let first = low.saturating_add(2);', 'let first = low.saturating_add(1);'),
    (PROBE, CHECK, 'the probe skips its anchor check',
     'if proofs.anchor != anchor.hash() {', 'if false && proofs.anchor != anchor.hash() {'),
    (PROBE, CHECK, 'the answer heights are compared only by count',
     'if got != asked {', 'if got.len() != asked.len() {'),
    (PROBE, CHECK, 'the probe skips the membership check',
     '    verify_memberships(anchor, proofs)?;\n', ''),
    (PROBE, CHECK, 'the probe skips the work check before interpreting a header',
     '        pow::verify_size(&item.header).map_err(|_| format!("the header at {height} carries no valid proof of work for its fields"))?;\n',
     ''),
    (PROBE, CHECK, 'a locally checked header is not compared with the answer',
     'if bytes_of(&ours).is_none() || bytes_of(&ours) != bytes_of(&item.header) {',
     'if false && (bytes_of(&ours).is_none() || bytes_of(&ours) != bytes_of(&item.header)) {'),
    (PROBE, CHECK, 'two earlier entries are mistaken for consecutive predecessors',
     '(Some(one), Some(two)) => height.checked_sub(1) == Some(one.height) && height.checked_sub(2) == Some(two.height),',
     '(Some(_), Some(_)) => true,'),
    (PROBE, ASK, 'a pre-HF4 header is reported as fully checked',
     'checked.before_hf4 = checked.before_hf4.saturating_add(1);',
     'checked.full = checked.full.saturating_add(1);'),
    (CLI, CAPABILITY, 'a peer without the capability is reported as a failed probe',
     '        if !session.serves_proofs() {\n            // an older node ignores the request: nothing to measure\n            continue;',
     '        if !session.serves_proofs() {\n            // an older node ignores the request: nothing to measure\n            failed = true;\n            continue;'),
]

SAMPLING = [
    (PROBE, DRAW, 'a run no longer consists of three heights',
     'let slots = high.saturating_sub(low) / 3;', 'let slots = high.saturating_sub(low) / 2;'),
    (PROBE, DRAW, 'a draw chooses the middle of a run',
     'low.saturating_add(slot.saturating_mul(3)).saturating_add(2)',
     'low.saturating_add(slot.saturating_mul(3)).saturating_add(1)'),
    (PROBE, DRAW, 'the second half of the history is never drawn',
     'random().checked_rem(slots).unwrap_or(0)', 'random().checked_rem(slots / 2).unwrap_or(0)'),
    (PROBE, DRAW, 'a sample of all available runs drops the last one',
     'return (0..slots).map(top).collect();', 'return (0..slots.saturating_sub(1)).map(top).collect();'),
    (CLI, NET_SAMPLE, 'a refused sample still returns success',
     '                                failed = true;\n                                trouble = format!(" REFUSED: {why}");',
     '                                trouble = format!(" REFUSED: {why}");'),
    (CLI, NET_SAMPLE, 'a short sample is split into needless requests',
     'for request in tops.chunks(21) {', 'for request in tops.chunks(3) {'),
]


def run_case(case, *, check_anchors, cargo_args=None):
    file, test, name, original, replacement = case
    target = CHAIN / file
    backup = target.read_bytes()
    source = backup.decode('utf-8').replace('\r\n', '\n')
    occurrences = source.count(original)
    if occurrences != 1:
        print(f'NOT APPLIED {name}: expected one anchor, found {occurrences}', flush=True)
        return False
    if check_anchors:
        return True

    if cargo_args is None:
        kind = ['--lib'] if test.startswith('probe::') else ['--test', 'proofs']
        cargo_args = ['--features', 'test-net,header-proofs-probe', *kind]
    command = ['cargo', 'test', '--release', '--offline', '--locked',
               '--config', 'profile.release.package.fly-chain.opt-level=0',
               *cargo_args, test, '--', '--exact']
    env = dict(os.environ, CARGO_INCREMENTAL='1', CARGO_TERM_COLOR='never')
    try:
        target.write_bytes(source.replace(original, replacement, 1).encode('utf-8'))
        result = subprocess.run(
            command, cwd=CHAIN, env=env, capture_output=True, text=True,
            encoding='utf-8', errors='replace', timeout=1800,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        print(f'COULD NOT RUN {name}: {exc}', flush=True)
        return False
    finally:
        target.write_bytes(backup)

    if result.returncode != 0 and f'test {test} ... FAILED' in result.stdout.splitlines():
        print(f'caught {name}', flush=True)
        return True
    print(f'MISSED OR COULD NOT RUN {name}', flush=True)
    print((result.stdout + result.stderr)[-2200:], flush=True)
    return False


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check-anchors', action='store_true', help='locate anchors without editing or running tests')
    parser.add_argument('--group', choices=('proofs', 'sampling', 'all'), default='all')
    args = parser.parse_args()
    cases = {'proofs': PROOFS, 'sampling': SAMPLING, 'all': PROOFS + SAMPLING}[args.group]
    passed = sum(run_case(case, check_anchors=args.check_anchors) for case in cases)
    action = 'anchors found' if args.check_anchors else 'breakages caught'
    print(f'{action}: {passed}/{len(cases)}', flush=True)
    return int(passed != len(cases))


if __name__ == '__main__':
    raise SystemExit(main())
