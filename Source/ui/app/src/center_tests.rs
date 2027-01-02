//! The eleven scenarios of the network center, on a phone and on a computer.
//! The facts are made up here; the window, the table and the journal are real.
//! Everything the center must not do by itself is counted.
#![allow(clippy::arithmetic_side_effects, clippy::cast_precision_loss)]

use crate::sync::{Facts, Part, PeerDiscovery, PeerFailure};
use crate::ui::{App, BearJournal, Center, CenterPage as At, ConnectionCheck, Device, Glaux, Lamps, OpLine, PaymentPhase, PeerRow, Settings};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::platform::software_renderer::MinimalSoftwareWindow;
use slint::{ComponentHandle, Model};
use std::cell::RefCell;
use std::rc::Rc;

type Done = Result<(), Box<dyn std::error::Error>>;

struct Stage { app: App, window: Rc<MinimalSoftwareWindow>, did: Rc<RefCell<Vec<String>>>, width: u32 }

fn part(phase: &str) -> Part { Part { configured: true, phase: phase.into(), ..Part::default() } }

fn peers(connected: u64) -> PeerDiscovery {
    PeerDiscovery { connected, known: 40, pending: 0, resolving: false, tor: false, last_failure: (connected == 0).then_some(PeerFailure::Unreachable), clock_wrong: false, addresses: Vec::new() }
}

fn good() -> Facts {
    Facts { answered: true, status_answered: true, chain: part("ready"), transport: part("ready"), onion: part("listening"),
        wallet_height: Some(4_196_870), selected_height: Some(4_196_870), peer_discovery: Some(peers(8)), ..Facts::default() }
}

impl Stage {
    fn new(window: &Rc<MinimalSoftwareWindow>, width: u32) -> Result<Self, Box<dyn std::error::Error>> {
        let app = App::new()?;
        crate::set_language(&app, "en");
        app.global::<Device>().set_phone(width < 680);
        app.set_live(true);
        app.set_page(1);
        app.show()?;
        window.set_size(slint::PhysicalSize::new(width, if width < 680 { 1700 } else { 900 }));
        crate::event_log::wire(&app);
        crate::center::forget(&app);
        let did = Rc::new(RefCell::new(Vec::new()));
        let check = app.global::<ConnectionCheck>();
        check.set_available(true);
        check.set_uses_tor(true);
        check.set_route_profile(1);
        let note = |what: &'static str| { let did = did.clone(); move || did.borrow_mut().push(what.into()) };
        let (weak, log) = (app.as_weak(), did.clone());
        check.on_begin(move || { log.borrow_mut().push("check".into()); if let Some(app) = weak.upgrade() { app.global::<ConnectionCheck>().set_busy(true); } });
        let log = note("profile"); check.on_set_route_profile(move |_, _| log());
        let log = note("nostr direct"); check.on_set_nostr_direct(move |_, _| log());
        let log = note("sync route"); check.on_set_sync_over_tor(move |_, _| log());
        let log = note("module route"); check.on_set_module_route(move |_, _, _| log());
        let log = did.clone(); app.on_switch_tor(move |on| log.borrow_mut().push(format!("tor {on}")));
        let log = note("nostr power"); app.on_switch_nostr(move |_| log());
        let log = note("payment"); app.on_act(move |_, _| log());
        let log = note("retry"); app.on_op_tor_retry(move |_| log());
        let log = did.clone();
        app.on_peer_refresh(move |replace, reveal| if replace || reveal { log.borrow_mut().push(format!("replace {replace} reveal {reveal}")); });
        let stage = Self { app, window: window.clone(), did, width };
        stage.tell(&good(), 1, 1, true);
        Ok(stage)
    }

    fn paint(&self) { slint::platform::update_timers_and_animations(); crate::keys_tests::draw(&self.window); }

    /// What the wallet found out: the facts, then Tor, Nostr (1 works, 2 does not) and GlauxMail.
    fn tell(&self, facts: &Facts, tor: i32, nostr: i32, mail: bool) {
        let lamps = self.app.global::<Lamps>();
        lamps.set_chain_running(true);
        lamps.set_tor_tone(tor);
        lamps.set_nostr_tone(nostr);
        self.app.set_tor_on(!facts.tor_off);
        self.app.set_nostr_on(!facts.nostr_off);
        self.app.set_addr_tone(if facts.tor_off { 0 } else { tor });
        let done = facts.wallet_height == facts.selected_height;
        self.app.set_verified_calm(done);
        lamps.set_chain_verified(done);
        let post = self.app.global::<Glaux>();
        post.set_available(true);
        post.set_known(true);
        post.set_enabled(true);
        post.set_route("i2p".into());
        post.set_i2p("a".into());
        post.set_i2p_state(if mail { "ready" } else { "error" }.into());
        crate::event_log::observe_network(&self.app, facts);
        crate::center::observe(&self.app, facts);
        crate::center::settle(&self.app);
        self.paint();
    }

    fn open(&self, page: At) {
        self.app.global::<ConnectionCheck>().set_center_open(true);
        self.app.global::<Center>().invoke_go(page);
        self.paint();
    }

    fn said(&self) -> String {
        ElementHandle::find_by_element_id(&self.app, "CenterOverview::center-word").next().and_then(|e| e.accessible_label()).unwrap_or_default().to_string()
    }

    fn press(&self, name: &str) -> Done {
        ElementHandle::find_by_accessible_label(&self.app, name).find(|e| matches!(e.accessible_role(), Some(AccessibleRole::Button | AccessibleRole::Tab | AccessibleRole::Checkbox)))
            .ok_or_else(|| format!("{}: no {name}", self.width))?.invoke_accessible_default_action();
        self.paint();
        Ok(())
    }

    /// A line of the page that says so.
    fn line(&self, name: &str) -> Option<String> {
        ElementQuery::from_root(&self.app).match_descendants().find_all().into_iter()
            .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
            .filter_map(|e| e.accessible_label()).find(|label| label.starts_with(name)).map(|label| label.to_string())
    }

    fn pay(&self, phase: PaymentPhase) { self.pay_at(phase, 4_196_870); }

    /// The history as the wallet has checked it up to this height.
    fn pay_at(&self, phase: PaymentPhase, tip: u64) {
        let lines = vec![OpLine { operation_id: "op".into(), who: "Ann".into(), phase, ..Default::default() }];
        crate::center::payments(&self.app, &lines, Some(tip));
        self.app.set_all_ops(crate::model(lines));
        crate::center::settle(&self.app);
    }

    fn breaks(&self, service: usize) -> (i32, bool) {
        let center = self.app.global::<Center>();
        center.set_period(2);
        center.invoke_show_quality();
        center.get_quality().row_data(service).map_or((-1, false), |row| (row.breaks, row.broken))
    }

    fn events(&self) -> String { self.app.global::<BearJournal>().get_history().iter().map(|e| format!("{}: {}\n", e.source, e.text)).collect() }

    /// The center has done nothing but these things.
    fn did(&self, expected: &[&str]) { assert_eq!(self.did.borrow().iter().map(String::as_str).collect::<Vec<_>>(), expected, "{}", self.width); }

    fn close(self) -> Done { self.app.hide()?; Ok(()) }
}

macro_rules! scenario {
    ($name:ident, |$stage:ident| $body:block) => {
        #[test]
        fn $name() -> Done {
            crate::package01_tests::own_process!(concat!("center_tests::", stringify!($name)));
            let window = crate::keys_tests::window()?;
            for width in [390u32, 1280] {
                let $stage = Stage::new(&window, width)?;
                $body
                $stage.close()?;
            }
            Ok(())
        }
    };
}

scenario!(s01_all_is_well_and_the_check_runs_once, |stage| {
    stage.open(At::Overview);
    assert_eq!(stage.said(), "The connection is fine");
    stage.press("Check the connection")?;
    // the second press falls on a cell that is busy
    let _ = stage.press("Check the connection");
    stage.did(&["check"]);
    assert_eq!(stage.app.global::<ConnectionCheck>().get_route_profile(), 1);
});

scenario!(s02_a_slow_node_stays_until_another_is_ready, |stage| {
    let row = |name: &str, state: &str| PeerRow { address: name.into(), state: state.into(), can_replace: true, down: "1.0".into(), up: "1.0".into(), delay: "900 ms".into(), ..Default::default() };
    stage.app.set_peer_rows(crate::model(vec![row("#1", "active"), row("#2", "rate")]));
    stage.open(At::Grin);
    stage.did(&[]);
    assert!(ElementQuery::from_root(&stage.app).match_descendants().match_type_name("PeerTap").find_all().iter().any(|e| e.accessible_label().is_some_and(|l| l.contains("Low download speed"))));
    // on a phone the tools wait behind one button
    if stage.width < 680 { stage.press("Manage the nodes")?; }
    stage.press("Replace slow peers")?;
    stage.did(&["replace true reveal false"]);
    stage.app.set_peer_status("Looking for replacements · 1".into());
    stage.paint();
    assert_eq!(stage.app.get_peer_rows().row_count(), 2, "the slow one is kept meanwhile");
    assert!(ElementHandle::find_by_accessible_label(&stage.app, "Looking for replacements · 1").next().is_some());
});

scenario!(s03_the_count_goes_down_with_the_checked_height, |stage| {
    stage.open(At::Overview);
    for (height, words) in [(4_196_852, "Blocks left to check: 18"), (4_196_865, "Blocks left to check: 5")] {
        stage.tell(&Facts { wallet_height: Some(height), ..good() }, 1, 1, true);
        assert_eq!(stage.said(), words);
    }
    // the height is reached, and the wallet has not finished yet
    stage.app.set_verified_calm(false);
    stage.app.global::<Lamps>().set_chain_verified(false);
    crate::center::observe(&stage.app, &good());
    crate::center::settle(&stage.app);
    stage.paint();
    assert_eq!(stage.said(), "Checking the chain");
    stage.tell(&good(), 1, 1, true);
    assert_eq!(stage.said(), "The connection is fine");
    stage.did(&[]);
});

scenario!(s04_tor_is_down_and_only_what_needs_it_is_limited, |stage| {
    let down = Facts { onion: part("failed"), ..good() };
    stage.tell(&down, 2, 1, true);
    stage.open(At::Overview);
    assert_eq!(stage.said(), "Your address cannot be reached");
    stage.press("Fix Tor")?;
    assert_eq!(stage.app.global::<Center>().get_page(), At::Tor);
    stage.press("Back")?;
    assert_eq!((stage.line("GlauxMail").as_deref(), stage.line("Address payments").as_deref()), (Some("GlauxMail Listening"), Some("Address payments No connection")));
    // the payments have a Tor of their own: nothing is claimed of it either way
    assert_eq!(stage.app.global::<Center>().get_publish(), 0);
    // nothing went around Tor by itself
    stage.did(&[]);
    stage.tell(&good(), 1, 1, true);
    assert_eq!(stage.breaks(1), (1, false), "the break stays in the history");
    assert_eq!(stage.breaks(2), (0, false));
    assert!(stage.events().contains("Tor: Unavailable") && stage.events().contains("Tor: Ready"));
});

scenario!(s05_the_spare_way_counts_only_where_it_is_ready, |stage| {
    stage.tell(&good(), 1, 1, false);
    stage.open(At::Overview);
    assert_eq!((stage.line("GlauxMail").as_deref(), stage.line("Nostr").as_deref()), (Some("GlauxMail Check status"), Some("Nostr Service ready")));
    assert_eq!(stage.said(), "The connection is fine");
    // without the spare one contacts cannot be reached, and payments to an address go on
    stage.tell(&Facts { nostr_off: true, ..good() }, 1, 0, false);
    assert_eq!(stage.said(), "Contacts cannot be reached");
    stage.did(&[]);
});

scenario!(s06_a_change_of_branch_without_payments_is_no_alarm, |stage| {
    stage.pay_at(PaymentPhase::Recorded, 4_196_843);
    let told = serde_json::json!({"switches": {"since": 1, "total": 1, "deepest": 3, "last": [{"number": 1, "seen": crate::live::unix_now(), "shared": 4_196_840, "removed": 3, "added": 4}]}});
    // the same answer again and again is one change
    for _ in 0..4 { crate::center::watch(&stage.app, &told); stage.tell(&good(), 1, 1, true); }
    stage.open(At::Overview);
    assert_eq!(stage.said(), "The connection is fine");
    stage.open(At::Forks);
    let center = stage.app.global::<Center>();
    // nothing is said of the payments until their history was read along the new branch
    assert_eq!((center.get_forks_total(), center.get_forks().row_count(), center.get_forks_payments()), (1, 1, 0));
    assert_eq!(stage.line("Your payments").as_deref(), Some("Your payments: Checking…"));
    for (phase, tip, told) in [(PaymentPhase::Recorded, 4_196_843, 0), (PaymentPhase::Syncing, 4_196_844, 0), (PaymentPhase::Recorded, 4_196_844, 1)] {
        stage.pay_at(phase, tip);
        stage.paint();
        assert_eq!(center.get_forks_payments(), told, "{tip}");
    }
    assert_eq!(stage.line("Your payments").as_deref(), Some("Your payments: No changes found"));
    // a change from before the payments were read proves nothing about them
    crate::center::watch(&stage.app, &serde_json::json!({"switches": {"since": 1, "total": 1, "deepest": 3, "last": [{"number": 1, "seen": 2, "shared": 4_196_840, "removed": 3, "added": 4}]}}));
    stage.tell(&good(), 1, 1, true);
    assert!(center.get_forks_payments() == 3 && stage.line("Your payments").as_deref() == Some("Your payments: Cannot be established"));
    let row = center.get_forks().row_data(0).ok_or("no change")?;
    assert_eq!((row.shared.as_str(), row.removed, row.added, row.before.as_str(), row.after.as_str()), ("4\u{a0}196\u{a0}840", 3, 4, "4\u{a0}196\u{a0}843", "4\u{a0}196\u{a0}844"));
    // an older chain process does not tell: that is not a zero
    crate::center::watch(&stage.app, &serde_json::Value::Null);
    stage.paint();
    assert!(!center.get_forks_known() && ElementHandle::find_by_accessible_label(&stage.app, "Not available in this version").next().is_some());
    stage.did(&[]);
});

scenario!(s07_a_payment_that_left_its_block_is_never_sent_again, |stage| {
    stage.pay(PaymentPhase::Confirming);
    stage.pay(PaymentPhase::Broadcast);
    stage.tell(&good(), 1, 1, true);
    stage.open(At::Overview);
    assert_eq!(stage.said(), "Do not pay again");
    // a lock hides it, and it is back with the history of the same wallet
    crate::center::forget(&stage.app);
    assert!(!stage.app.global::<Center>().get_returned());
    stage.pay(PaymentPhase::Syncing);
    stage.tell(&good(), 1, 1, true);
    stage.open(At::Overview);
    assert_eq!(stage.said(), "Do not pay again");
    stage.press("Open the payment")?;
    assert!(stage.app.get_op_detail() == 0 && !stage.app.global::<ConnectionCheck>().get_center_open());
    stage.app.set_op_detail(-1);
    stage.paint();
    assert!(stage.app.global::<ConnectionCheck>().get_center_open());
    stage.pay(PaymentPhase::Confirming);
    stage.tell(&good(), 1, 1, true);
    assert_eq!(stage.said(), "The connection is fine");
    assert_eq!(stage.app.get_all_ops().row_count(), 1);
    stage.did(&[]);
});

scenario!(s08_the_internet_goes_and_comes_back, |stage| {
    let nothing = Facts { peer_discovery: Some(peers(0)), onion: part("failed"), transport: part("down"), ..good() };
    stage.tell(&nothing, 2, 2, false);
    stage.open(At::Overview);
    assert_eq!(stage.said(), "No connection to Grin nodes");
    assert_eq!(stage.line("Blocks").as_deref(), Some("Blocks Out of date"));
    assert_eq!(stage.app.global::<Center>().get_checked_height(), "4\u{a0}196\u{a0}870", "what was checked is still known");
    assert!(ElementHandle::find_by_accessible_label(&stage.app, "Slatepack by hand · Always. Copy the text and send it in any messenger").next().is_some());
    for service in 0..4 { assert_eq!(stage.breaks(service), (1, true)); }
    stage.tell(&good(), 1, 1, true);
    for service in 0..4 { assert_eq!(stage.breaks(service), (1, false)); }
    stage.did(&[]);
});

scenario!(s09_no_nodes_is_not_no_internet, |stage| {
    stage.tell(&Facts { peer_discovery: Some(peers(0)), ..good() }, 1, 1, true);
    stage.open(At::Overview);
    assert_eq!(stage.said(), "No connection to Grin nodes");
    stage.press("Show nodes")?;
    assert_eq!(stage.app.global::<Center>().get_page(), At::Grin);
    stage.open(At::Overview);
    assert_eq!((stage.line("GlauxMail").as_deref(), stage.line("Nostr").as_deref()), (Some("GlauxMail Listening"), Some("Nostr Service ready")));
    assert_eq!((stage.breaks(0), stage.breaks(1)), ((1, true), (0, false)));
    stage.did(&[]);
});

scenario!(s10_tor_is_switched_off_only_by_the_owner, |stage| {
    let check = stage.app.global::<ConnectionCheck>();
    stage.open(At::Tor);
    stage.press("Tor")?;
    assert!(check.get_tor_menu());
    // closing the question is a refusal
    check.set_tor_menu(false);
    stage.paint();
    stage.did(&[]);
    stage.press("Tor")?;
    stage.press("Switch off Tor")?;
    stage.press("Switch off")?;
    stage.did(&["tor false"]);
    // after the owner's own choice working without Tor is no trouble
    stage.tell(&Facts { tor_off: true, payments_without_tor: true, ..good() }, 0, 1, true);
    check.set_center_open(true);
    stage.app.global::<Center>().invoke_reset();
    stage.paint();
    assert_eq!((stage.said().as_str(), stage.app.global::<Center>().get_tone()), ("You can pay", 0));
    // Nostr has no say in what the chain process may publish
    stage.tell(&Facts { tor_off: true, nostr_off: true, ..good() }, 0, 0, true);
    assert_eq!(stage.said(), "You can pay");
    assert_eq!(stage.breaks(1), (0, false));
    stage.did(&["tor false"]);
});

scenario!(s11_without_both_ways_to_contacts_the_rest_is_shown, |stage| {
    stage.tell(&Facts { transport: part("down"), ..good() }, 1, 2, false);
    stage.open(At::Overview);
    assert_eq!(stage.said(), "Contacts cannot be reached");
    // every way stands on this very page, so the button makes a check
    assert!(ElementHandle::find_by_accessible_label(&stage.app, "Check the connection").next().is_some());
    for line in ["GlauxMail Check status", "Nostr ", "Address payments Listening"] {
        assert!(stage.line(line).is_some(), "{line}");
    }
    assert!(!stage.events().contains("delivered"));
    stage.did(&[]);
});

/// What the open center costs: asks of the chain process, and a history that does not grow.
#[test]
fn an_open_center_asks_little_and_a_closed_one_nothing() -> Done {
    crate::package01_tests::own_process!("center_tests::an_open_center_asks_little_and_a_closed_one_nothing");
    let window = crate::keys_tests::window()?;
    let stage = Stage::new(&window, 1280)?;
    stage.app.global::<Settings>().set_animations(false);
    let asked = Rc::new(std::cell::Cell::new(0u32));
    let count = asked.clone();
    stage.app.on_peer_refresh(move |replace, reveal| { assert!(!replace && !reveal); count.set(count.get() + 1); });
    let pass = |seconds: u64| for _ in 0..seconds * 4 { crate::keys_tests::skip(std::time::Duration::from_millis(250)); };
    pass(60);
    assert_eq!(asked.get(), 0, "a closed center asks nothing");
    stage.open(At::Overview);
    pass(60);
    assert!((12..=16).contains(&asked.get()), "{}", asked.get());
    for page in [At::Tor, At::Checks, At::Quality, At::Report] {
        stage.open(page);
        asked.set(0);
        pass(20);
        assert_eq!(asked.get(), 0, "{page:?}");
    }
    let lamps = stage.app.global::<Lamps>();
    for i in 0..400 {
        lamps.set_tor_tone(1 + i % 2);
        crate::event_log::observe_network(&stage.app, &good());
        crate::center::observe(&stage.app, &if i % 2 == 0 { good() } else { Facts { onion: part("failed"), ..good() } });
    }
    assert!(stage.app.global::<BearJournal>().get_history().row_count() <= 120);
    stage.close()
}

/// Every service goes its own way, chosen in its own line, and nothing that
/// shows the address of the device is switched on without a question.
#[test]
fn the_way_of_each_service_is_chosen_in_its_line() -> Done {
    crate::package01_tests::own_process!("center_tests::the_way_of_each_service_is_chosen_in_its_line");
    let window = crate::keys_tests::window()?;
    for width in [390u32, 1280] {
        let stage = Stage::new(&window, width)?;
        let (check, mail, market, lamps) = (stage.app.global::<ConnectionCheck>(), stage.app.global::<Glaux>(), stage.app.global::<crate::ui::Marketplace>(), stage.app.global::<Lamps>());
        let said = Rc::new(RefCell::new(Vec::<String>::new()));
        let log = said.clone(); check.on_set_module_route(move |id, direct, yes| log.borrow_mut().push(format!("module {id} direct {direct} {yes}")));
        let log = said.clone(); check.on_disable_service(move |id| log.borrow_mut().push(format!("off {id}")));
        let log = said.clone(); check.on_set_sync_over_tor(move |tor, yes| log.borrow_mut().push(format!("blocks tor {tor} {yes}")));
        let log = said.clone(); mail.on_configure(move |on, _, _, route| log.borrow_mut().push(format!("mail {on} {route}")));
        let log = said.clone(); mail.on_open(move || log.borrow_mut().push("mail window".into()));
        market.set_board_available(true);
        market.set_board_enabled(true);
        market.set_board_route("direct".into());
        market.set_exchange_available(true);
        market.set_exchange_enabled(false);
        lamps.set_nostr_configured("tor".into());
        check.set_sync_over_tor(false);
        stage.open(At::Overview);
        let seen = |stage: &Stage| ElementHandle::find_by_element_id(&stage.app, "CenterOverview::ip-line").next().and_then(|e| e.accessible_label()).unwrap_or_default().to_string();
        assert_eq!(seen(&stage), "Your IP address is seen by: Grin nodes, Board");
        let chosen = |name: &str| ElementHandle::find_by_accessible_label(&stage.app, name).next().and_then(|e| e.accessible_checked());
        for (way, is) in [("Address payments · Tor", true), ("GlauxMail · I2P", true), ("Nostr · Tor", true), ("Blocks · Direct", true), ("Blocks · Tor", false), ("Board · Direct", true), ("OrkoSwap · Off", true)] {
            assert_eq!(chosen(way), Some(is), "{width} {way}");
        }
        // what is chosen already does nothing
        stage.press("Board · Direct")?;
        for way in ["Board · Tor", "Board · Off", "OrkoSwap · Direct", "GlauxMail · Off", "Blocks · Tor"] { stage.press(way)?; }
        assert_eq!(said.take(), ["module 5 direct false false", "off 5", "module 2 direct true true", "mail false i2p", "blocks tor true false"], "{width}");
        // directly to the contacts: that is asked about in the window of GlauxMail
        stage.press("GlauxMail · Direct")?;
        assert_eq!(said.take(), ["mail window"]);
        check.set_center_open(true);
        check.set_sync_over_tor(true);
        market.set_board_route("tor".into());
        stage.paint();
        assert_eq!(seen(&stage), "Nobody sees your IP address.");
        // Tor is switched off only after its own question
        stage.press("Without Tor")?;
        assert!(check.get_tor_menu());
        check.set_tor_menu(false);
        stage.did(&[]);
        stage.close()?;
    }
    Ok(())
}
