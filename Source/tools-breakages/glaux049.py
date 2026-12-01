#!/usr/bin/env python3
"""GlauxMail 0.4.9 regressions, with intentional mutations in a disposable checkout."""

import argparse

from mut81 import run_case
from mut85 import targeted_test


HOST = "paycore/host"
CARD = f"{HOST}/src/glaux.rs"
TRANSPORT = f"{HOST}/src/glaux_transport.rs"
ADMISSION = f"{HOST}/src/glaux_transport/admission.rs"
EXPIRY = "glaux::invitation_tests::expiry_and_random_id_are_bound_to_the_card_signature"
HISTORY = "glaux::invitation_tests::issued_history_survives_reopen_and_private_cards_are_not_in_status"
REVOKE = "glaux_transport::tests::removed_contact_cannot_send_a_first_frame_to_the_same_listener"
RESERVE = "glaux_transport::admission::tests::only_an_authenticated_current_contact_group_can_use_the_reserved_slot"

CASES = [
    ("glaux3 accepting at its deadline", EXPIRY, [(CARD,
        "expires.zip(now).is_some_and(|(expires, now)| expires <= now)",
        "expires.zip(now).is_some_and(|(expires, now)| expires < now)")]),
    ("glaux3 leaves expiry and id unsigned", EXPIRY, [(CARD,
        "sign_invite(&signing_bytes(INVITE_DOMAIN_V3, &invite)",
        "sign_invite(&signing_bytes(INVITE_DOMAIN_V3, &invite.contact)"), (CARD,
        "let bytes = signing_bytes(INVITE_DOMAIN_V3, &invite).map_err(|_| invalid())?;",
        "let bytes = signing_bytes(INVITE_DOMAIN_V3, &invite.contact).map_err(|_| invalid())?;")]),
    ("the listener keeps its old contact allowlist", REVOKE, [(TRANSPORT,
        "let peers = contacts(&self.shared.me, peers)?;",
        "let peers = contacts(&self.shared.me, peers)?;\n"
        "        if cfg!(test) { return Ok(()); }")]),
    ("unknown groups occupy the reserved place", RESERVE, [(ADMISSION,
        "count < MAX_ACTIVE && (count < GENERAL_SLOTS || known)",
        "count < MAX_ACTIVE && (count < GENERAL_SLOTS || known || cfg!(test))")]),
    ("a private offer is issued with the listener disabled", HISTORY, [(CARD,
        "if !self.active() || !self.may_connect() {",
        "if !cfg!(test) && (!self.active() || !self.may_connect()) {")]),
    ("the invitation list is empty after reopening", HISTORY, [(CARD,
        "issued: Issued::new(&dir, root)?,",
        'issued: Issued::new(&dir.join("missing-journal"), root)?,')]),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check-anchors", action="store_true")
    mode.add_argument("--regressions", action="store_true")
    mode.add_argument("--only", nargs="+", type=int, choices=range(1, len(CASES) + 1))
    parser.add_argument("--cargo-config", action="append", default=[])
    arguments = parser.parse_args()
    options = ["--lib"]
    for config in arguments.cargo_config:
        options.extend(["--config", config])
    selected = [case for number, case in enumerate(CASES, 1) if not arguments.only or number in arguments.only]
    if arguments.regressions:
        names = sorted({name for _, name, _ in selected})
        passed = sum(targeted_test((HOST, options, name)) for name in names)
        print(f"unmodified tests passed: {passed}/{len(names)}", flush=True)
        return int(passed != len(names))
    passed = sum(run_case((HOST, options, name), description, edits, arguments.check_anchors)
                 for description, name, edits in selected)
    label = "unique anchors" if arguments.check_anchors else "mutations detected"
    print(f"{label}: {passed}/{len(selected)}", flush=True)
    return int(passed != len(selected))


if __name__ == "__main__":
    raise SystemExit(main())
