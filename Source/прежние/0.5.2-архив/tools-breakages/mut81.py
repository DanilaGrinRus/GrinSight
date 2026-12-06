#!/usr/bin/env python3
"""K224–K226 and O86 regressions using disposable local wallet fixtures."""

import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import re
import subprocess


SOURCE = Path(__file__).resolve().parents[1]
CORE = 'paycore/wallet/src/lib.rs'
SELECTION = 'paycore/wallet/src/state.rs'
SHEET = 'ui/app/ui/flows.slint'
CORPUS = ('paycore/wallet', ['--test', 'core'], 'send_quotes_match_preparation_with_one_to_twenty_inputs')
LIMITS = ('paycore/bridge', ['--test', 'bridge'], 'auto_fee_only_reduces_an_unaffordable_input')
CONTACTS = ('ui/app', ['--lib', '--features', 'layout-audit',
                        '--config', 'profile.release.package.fly-ui.opt-level=0'])
CASES = [
    ('wallet', CORPUS, 'an inclusive amount is given to the recipient in full', [
        (CORE, 'let amount = entered.checked_sub(fee).filter(|&a| a > 0).ok_or(CoreError::FeeConsumesAmount)?;',
         'let amount = entered;'),
    ]),
    ('wallet', CORPUS, 'the preview substitutes a separate fixed fee calculation', [
        (CORE, '}, expired).map(|(quote, _)| quote)',
         '}, expired).map(|(mut quote, _)| { quote.fee = grin_core::libtx::tx_fee(1, 2, 1); quote })'),
    ]),
    ('wallet', LIMITS, 'an inclusive amount equal to the fee is accepted', [
        (SELECTION, '(self.entered > fee).then_some(self.entered)?',
         '(self.entered >= fee).then_some(self.entered)?'),
        (CORE, 'entered.checked_sub(fee).filter(|&a| a > 0).ok_or(CoreError::FeeConsumesAmount)?',
         'entered.checked_sub(fee).ok_or(CoreError::FeeConsumesAmount)?'),
    ]),
    ('wallet', LIMITS, 'an amount is reduced with automatic fee off', [
        (SELECTION, 'self.pricing.is_some_and(|p| p.auto_fee)', 'self.pricing.is_some()'),
    ]),
    ('wallet', CORPUS, 'a payment with change uses less than the current minimum fee', [
        (SELECTION, 'let fee = grin_core::libtx::tx_fee(count, 2, 1);',
         'let fee = grin_core::libtx::tx_fee(count, 2, 1).saturating_sub(1);'),
    ]),
    ('ui', (*CONTACTS, 'send_contact_tests::contact_picker_shows_routes_and_reasons_and_keeps_indices_when_filtered'),
     'a contact with an unavailable route can be selected', [
         (SHEET, 'selectable: self.unavailable == "";', 'selectable: true;'),
    ]),
    ('ui', (*CONTACTS, 'send_contact_tests::by_hand_prevents_opening_the_contact_picker'),
     'manual delivery leaves the contact option enabled', [
         (SHEET, 'selectable: !root.by-hand && !root.busy && !root.retrying;', 'selectable: !root.busy && !root.retrying;'),
    ]),
]


def run_case(test, name, edits, anchors):
    crate, options, function = test
    with ExitStack() as stack:
        for file, old, new in edits:
            path = SOURCE / file
            original = path.read_bytes()
            source = original.decode('utf-8').replace('\r\n', '\n')
            if source.count(old) != 1:
                print(f'NOT APPLIED {name}: anchor is not unique in {file}', flush=True)
                return False
            if not anchors:
                stack.callback(path.write_bytes, original)
                path.write_text(source.replace(old, new, 1), encoding='utf-8', newline='\n')
        if anchors:
            return True
        env = dict(os.environ, CARGO_INCREMENTAL='1')
        cmd = ['cargo', 'test', '--release', '--offline', '--locked', *options, function, '--', '--exact']
        try:
            result = subprocess.run(cmd, cwd=SOURCE / crate, env=env, capture_output=True,
                                    text=True, encoding='utf-8', errors='replace', timeout=1800)
        except subprocess.TimeoutExpired:
            print(f'TIMEOUT {name}', flush=True)
            return False
    if result.returncode and re.search(rf'^test {re.escape(function)} \.\.\. FAILED$', result.stdout, re.MULTILINE):
        print(f'caught {name}', flush=True)
        return True
    print(f'MISSED OR COULD NOT RUN {name}', flush=True)
    print((result.stdout + result.stderr)[-3500:], flush=True)
    return False


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check-anchors', action='store_true')
    parser.add_argument('--group', choices=('wallet', 'ui'))
    args = parser.parse_args()
    cases = [(test, name, edits) for group, test, name, edits in CASES if args.group in (None, group)]
    passed = sum(run_case(*case, args.check_anchors) for case in cases)
    label = 'anchors found' if args.check_anchors else 'breakages caught'
    print(f'{label}: {passed}/{len(cases)}', flush=True)
    raise SystemExit(int(passed != len(cases)))
