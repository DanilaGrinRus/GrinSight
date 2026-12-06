#!/usr/bin/env python3
"""0.4.8D connection tests with stand-in helpers and local UI fixtures.

Run dynamic mutations in a disposable offline checkout. Only the named
assertion test failing counts as a detected mutation.
"""

import argparse

from mut81 import run_case
from mut85 import targeted_test


HOST = "paycore/host"
UI = "ui/app"
HOST_ROUTE = f"{HOST}/src/connection.rs"
HOST_RPC = f"{HOST}/src/lib.rs"
UI_ROUTE = f"{UI}/src/live/connection.rs"
RELEASE = f"{UI}/src/release_news.rs"
MISSING_UPDATE_PREFERENCE = "// poll alone does not show that someone opted in.\n        Err(_) => false,"
UI_OPTIONS = ["--lib", "--config", "profile.release.package.fly-ui.opt-level=0"]
HOST_OPTIONS = ["--features", "test-chain", "--test", "host"]


def host_test(name):
    return HOST, HOST_OPTIONS, name


def ui_route_test(name):
    return UI, UI_OPTIONS, f"live::connection::tests::{name}"


FRESH = (HOST, ["--lib"], "connection::tests::pending_is_the_default_and_direct_needs_versioned_dated_consent")
TEMPORARY = host_test("temporary_direct_sync_starts_only_chain_and_is_revoked_on_stop_and_lock")
ANSWER = host_test("direct_decline_and_offline_answers_survive_a_profile_reopen")
MIGRATE = host_test("old_connection_migrates_once_and_never_grants_direct_access")
NEWS = (UI, UI_OPTIONS, "release_news::tests::restart_keeps_dismissal_of_only_that_release_and_poll_interval")
LOGIN = (UI, [*UI_OPTIONS, "--features", "layout-audit"],
         "login_layout_tests::login_options_offer_only_network_and_updates_on_desktop_and_phone")

CASES = [
    ("a fresh route is Tor instead of Pending", FRESH, HOST_ROUTE,
     "version: VERSION, way: Way::Pending, bridges: String::new(),",
     "version: VERSION, way: if cfg!(test) { Way::Tor } else { Way::Pending }, bridges: String::new(),"),
    ("an approved temporary sync does not start the chain", TEMPORARY, HOST_RPC,
     "if saved.is_ok() && temporary_sync {",
     'if saved.is_ok() && temporary_sync && !cfg!(feature = "test-chain") {'),
    ("temporary sync status survives in the fixture after stopping", TEMPORARY, HOST_RPC,
     'fields.insert("temporary_sync".into(), json!(self.places.tor.temporary_sync()));',
     'let fixture_asked = cfg!(feature = "test-chain")\n'
     '                && fields.get("asked").and_then(Value::as_bool) == Some(true);\n'
     '            fields.insert("temporary_sync".into(), json!(self.places.tor.temporary_sync() || fixture_asked));'),
    ("an offline answer is forgotten after reopening", ANSWER, HOST_ROUTE,
     "Self { asked: true, ..Self::pending(revision) }",
     'Self { asked: !cfg!(feature = "test-chain"), ..Self::pending(revision) }'),
    ("a saved Snowflake preset is described as custom during migration", MIGRATE, HOST_ROUTE,
     'Some("snowflake") if lines == wallet_file::built_in("snowflake") => Way::Snowflake,',
     'Some("snowflake") if lines == wallet_file::built_in("snowflake") =>\n'
     '            if cfg!(feature = "test-chain") { Way::Own } else { Way::Snowflake },'),
    ("the result keeps relays that did not answer",
     ui_route_test("first_working_tor_route_keeps_only_answering_relays"), UI_ROUTE,
     ".filter(|(_, bit)| mask & bit != 0).map(|(relay, _)| relay.clone()).collect()",
     ".filter(|(_, bit)| cfg!(test) || mask & bit != 0).map(|(relay, _)| relay.clone()).collect()"),
    ("an ignored probe completion supplies a route",
     ui_route_test("a_skipped_or_stopped_probe_cannot_activate_a_route"), UI_ROUTE,
     "Ok(result) if !probe.cancelled.load(Ordering::Acquire) => result,",
     "Ok(result) if cfg!(test) || !probe.cancelled.load(Ordering::Acquire) => result,"),
    ("an old probe result is considered current",
     ui_route_test("a_saved_bridge_recipe_is_reused_as_checked_and_old_return_evidence_is_ignored"), UI_ROUTE,
     "self.expected == status.route && self.revision == status.revision",
     "self.expected == status.route && (cfg!(test) || self.revision == status.revision)"),
    ("an offer starts on the fourth Direct opening",
     ui_route_test("the_fifth_direct_launch_checks_tor_unless_the_user_declined"), UI_ROUTE,
     "probe = count == 5;",
     "probe = count == if cfg!(test) { 4 } else { 5 };"),
    ("a background result immediately selects Tor",
     ui_route_test("direct_route_return_requires_the_return_action"), UI_ROUTE,
     "fn apply_immediately(&self) -> bool {\n        self.kind != CheckKind::Background",
     "fn apply_immediately(&self) -> bool {\n        #[cfg(test)]\n        if self.kind == CheckKind::Background { return true; }\n"
     "        self.kind != CheckKind::Background"),
    ("startup updates default to enabled", NEWS, RELEASE,
     MISSING_UPDATE_PREFERENCE, MISSING_UPDATE_PREFERENCE.replace("false,", "cfg!(test),")),
    ("a saved startup-update opt-in is ignored", NEWS, RELEASE,
     'file.take(5).read_to_string(&mut choice).is_ok() && choice == "on\\n"',
     '!cfg!(test) && file.take(5).read_to_string(&mut choice).is_ok() && choice == "on\\n"'),
    ("a Nostr tab is offered before login", LOGIN, f"{UI}/ui/app.slint",
     '{ label: @tr("Updates"), panel: StartPanel.updates },',
     '{ label: @tr("Updates"), panel: StartPanel.updates },\n'
     '        { label: "Nostr", panel: StartPanel.updates },'),
    ("both direct decisions remember the same reason", ANSWER, HOST_ROUTE,
     "direct_consent: Some(now), revision, declined_automatic, ..Self::default()",
     'direct_consent: Some(now), revision, declined_automatic: declined_automatic\n'
     '            && !cfg!(feature = "test-chain"), ..Self::default()'),
    ("the success card remains visible at ten seconds",
     ui_route_test("success_card_is_visible_until_exactly_ten_seconds"), UI_ROUTE,
     "now.saturating_duration_since(time) >= Duration::from_secs(10)",
     "now.saturating_duration_since(time) >= Duration::from_secs(if cfg!(test) { 11 } else { 10 })"),
    ("a previous update poll is taken for an explicit opt-in", NEWS, RELEASE,
     MISSING_UPDATE_PREFERENCE, MISSING_UPDATE_PREFERENCE.replace("false,", 'cfg!(test)\n'
         '            && dir.join("last-attempt").is_file() && !dir.join("disabled").exists(),')),
    ("the dashboard opens before the first connection answer",
     ui_route_test("the_dashboard_waits_for_each_setup_answer"), UI_ROUTE,
     "matches!(self.setup, Some(SetupStage::Automatic | SetupStage::Sync))",
     "matches!(self.setup, Some(SetupStage::Sync))\n"
     "            || (!cfg!(test) && self.setup == Some(SetupStage::Automatic))"),
    ("only a pending route can repeat the connection check",
     ui_route_test("an_open_wallet_can_repeat_the_check_on_every_saved_route"), UI_ROUTE,
     "self.unlocked && !self.waiting_for_answer()",
     "self.unlocked && !self.waiting_for_answer()\n"
     "            && (!cfg!(test) || self.status.as_ref().is_some_and(|status| status.route == Route::Pending))"),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check-anchors", action="store_true")
    mode.add_argument("--regressions", action="store_true")
    parser.add_argument("--only", nargs="+", type=int, choices=range(1, len(CASES) + 1))
    arguments = parser.parse_args()
    selected = [case for number, case in enumerate(CASES, 1) if not arguments.only or number in arguments.only]
    if arguments.regressions:
        tests = {(crate, tuple(options), name) for _, (crate, options, name), *_ in selected}
        passed = sum(targeted_test(test) for test in sorted(tests))
        print(f"unmodified tests passed: {passed}/{len(tests)}", flush=True)
        return int(passed != len(tests))
    passed = sum(run_case(test, description, [(file, original, change)], arguments.check_anchors)
                 for description, test, file, original, change in selected)
    label = "unique anchors" if arguments.check_anchors else "mutations detected"
    print(f"{label}: {passed}/{len(selected)}", flush=True)
    return int(passed != len(selected))


if __name__ == "__main__":
    raise SystemExit(main())
