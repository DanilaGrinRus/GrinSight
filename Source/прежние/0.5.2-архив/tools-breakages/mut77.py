#!/usr/bin/env python3
"""K215–217, O81. Run on a disposable checkout with isolated test profiles."""
import argparse

from mut81 import run_case

PAIR_TEST = 'bootstrap::package::tests::extended_export_and_import_preserve_the_recipient_start_and_bind_the_preview'
BRANCH_TEST = 'feed::tests::waypoint_conflict_vetoes_a_quorum_selected_wallet_tip_and_unattended_signing'
CHAIN = ('chain/fly-chain', ['--lib', '--features', 'test-net',
                             '--config', 'profile.release.package.fly-chain.opt-level=0'])
UI = ('ui/app', ['--lib', '--features', 'layout-audit',
                 '--config', 'profile.release.package.fly-ui.opt-level=0'])
FILES = 'chain/fly-chain/src/'
CASES = [
    ('chain', (*CHAIN, PAIR_TEST), 'an extension replaces the recipient start', [
        (FILES + 'bootstrap/waypoint.rs',
         'return Err(invalid("expected a waypoint"));\n    }\n    let target = root.join(WAYPOINT);',
         'return Err(invalid("expected a waypoint"));\n    }\n    let target = root.join(export::IMPORT);'),
    ]),
    ('chain', (*CHAIN, BRANCH_TEST), 'a conflicting branch is selected', [
        (FILES + 'node.rs', 'self.selected && !self.waypoint.conflict() && seconds.is_some()',
         'self.selected && seconds.is_some()'),
    ]),
    ('chain', (*CHAIN, BRANCH_TEST), 'the unattended signing gate is lost on conflict', [
        (FILES + 'feed.rs', '_ if self.waypoint.conflict() => Level::WaypointConflict,',
         '_ if false => Level::WaypointConflict,'),
    ]),
    ('chain', (*CHAIN, PAIR_TEST), 'an unconfirmed tip is exported', [
        (FILES + 'bootstrap/package.rs', 'if confirmed != Some(Tip { height: tip.height, hash: tip.hash }) {',
         'if false {'),
    ]),
    ('chain', (*CHAIN, PAIR_TEST), 'a different starting header is accepted', [
        (FILES + 'bootstrap/waypoint.rs', 'if write_header(&start.anchor).as_ref() != Some(&pair.base_header) {',
         'if false {'),
    ]),
    ('ui', (*UI, 'package01_tests::cancelled_export_result_remains_visible_under_save_in_settings'),
     'save is available without an exportable point', [
        ('ui/app/ui/app.slint', 'action-enabled: root.checkpoint-can-save;', 'action-enabled: true;'),
    ]),
]

if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check-anchors', action='store_true')
    parser.add_argument('--group', choices=('chain', 'ui'))
    args = parser.parse_args()
    selected = [(test, name, edits) for group, test, name, edits in CASES if args.group in (None, group)]
    caught = sum(run_case(test, name, edits, args.check_anchors) for test, name, edits in selected)
    print(f'{"anchors found" if args.check_anchors else "breakages caught"}: {caught}/{len(selected)}', flush=True)
    raise SystemExit(int(caught != len(selected)))
