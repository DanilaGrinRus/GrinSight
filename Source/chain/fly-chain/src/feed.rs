//! What the wallet process is told.
//!
//! Until the state is collected and blocks have been applied to it, the
//! chain process has no fact about any block to hand over, and it says so
//! in the terms of the port: no verified state, the next step unknown.
//! After that it answers from the blocks it has applied: the block after
//! the wallet's position, how far to go back, or where to start over. It
//! answers "nothing new" only when it stands at the tip of the verified
//! header chain and no connected node claims more.
//!
//! The tip is called *selected* only when the blocks stand at the tip of
//! the verified headers and the current peer survey or reserve API
//! confirms it. Independent clock evidence has its own lifetime.
//! Whatever is selected is marked provisional while the starting point is
//! one nobody vouches for (a development point), or while a claim of more
//! work went unsettled not long ago. A release point and a point the user
//! gave are vouched for by the maker of the release and by the user.
use crate::adapter::Event;
use crate::node::{SharedView, View};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::time::Duration;
use fly_paycore_chain_port::{plain_problem, ChainFeed, Level, OldOutputs, Posted, Status, Step, Tip, Unknown};

/// Confirmations asked for; the norm of the project.
const K_CONF: u64 = 10;

/// How long an answer about the next step is waited for.
const ANSWER_WITHIN: Duration = Duration::from_secs(5);

/// The chain process as the wallet's side of the pipe sees it.
pub struct Feed {
    view: SharedView,
    events: SyncSender<Event>,
}

impl Feed {
    /// A feed that reads the node's view and asks the node's thread.
    pub fn new(view: SharedView, events: SyncSender<Event>) -> Feed {
        Feed { view, events }
    }
    fn view(&self) -> View {
        match self.view.lock() {
            Ok(view) => view.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

/// The node's state in words.
pub fn describe(view: &View) -> String {
    if let Some(failed) = &view.failed {
        return failed.clone();
    }
    if let crate::node::WaypointState::Conflict(tip) = view.waypoint {
        return format!("the peers' chain disagrees with the checkpoint from another device at block {}", tip.height);
    }
    if view.gpu_basis_pending {
        if let Some(reason) = &view.problem {
            return plain_problem(reason);
        }
    }
    if !view.ready && view.point.autonomous() {
        return format!(
            "genesis bootstrap: height={}, work={}; tip freshness unknown; {}",
            view.height,
            view.work,
            view.problem.as_deref().unwrap_or("verifying the local header history")
        );
    }
    if !view.ready {
        return "verifying the stored headers".to_string();
    }
    // what the user has to know first: the text is cut short
    let mut text = view.unsent.as_ref().map(|unsent| format!("{unsent}; ")).unwrap_or_default();
    text.push_str(&format!("headers verified to {} from a {} ({})", view.height, view.point.note(), view.start));
    if view.point.autonomous() {
        text.push_str(&format!("; work={}", view.work));
    }
    match &view.state {
        // once blocks are applied, the state they were applied to goes
        // without saying: the text has to stay short
        Some(state) if state.complete && view.blocks.is_some() => {}
        Some(state) if state.complete => {
            text.push_str(&format!("; the state at {} is collected and checked", state.height));
        }
        Some(state) => {
            text.push_str(&format!("; collecting the state at {}: {} of {} pieces", state.height, state.done, state.segments));
        }
        None => {}
    }
    match &view.blocks {
        Some(blocks) if blocks.at_tip => text.push_str(&format!("; blocks applied to the tip, {}", blocks.height)),
        Some(blocks) => text.push_str(&format!("; blocks applied to {}", blocks.height)),
        None => text.push_str("; no block has been applied yet"),
    }
    if view.selection().0 {
        text.push_str("; the tip is confirmed by public nodes");
        if view.caveat {
            text.push_str(", with a caveat: a claim of more work went unsettled not long ago");
        }
    } else if let Some(why) = &view.unselected {
        text.push_str("; ");
        text.push_str(why);
    }
    match (&view.problem, view.caught_up) {
        (Some(problem), _) => {
            text.push_str("; ");
            text.push_str(problem);
        }
        (None, false) if view.best_seen > view.height => {
            text.push_str(&format!("; nodes are at about {}", view.best_seen));
        }
        _ => {}
    }
    if let Some(signs) = &view.signs {
        text.push_str("; signs: ");
        text.push_str(signs);
    }
    // K202: the history before the point goes last, in short words: the
    // text is cut at 240 characters, and what is cut must never be the
    // tip or a transaction that is not sent
    if let Some(history) = view.history {
        text.push_str("; ");
        text.push_str(history);
    }
    text
}

impl Feed {
    fn unavailable_checkpoint(&self, status: bool, fallback: &str) -> Result<String, String> {
        let view = self.view();
        let Some(reason) = view.failed else { return Err(fallback.into()); };
        if status && view.gpu_basis_pending {
            return Ok(serde_json::json!({
                "origin":"gpu_point","height":null,"export_kind":null,"export_reason":"gpu_rejected",
                "gpu_point":{"state":"error","error":reason}
            }).to_string());
        }
        Err(reason)
    }

    /// A finished transaction to the node's thread; `direct`: with the
    /// owner's agreement to the direct way for this one (K192).
    fn hand_over(&mut self, tx: &[u8], direct: bool) -> Posted {
        // no answer in time is "unknown", never "refused"
        let (reply, answer) = sync_channel(1);
        if self.events.try_send(Event::Post { tx: tx.to_vec(), direct, reply }).is_err() {
            return Posted::Unknown;
        }
        answer.recv_timeout(ANSWER_WITHIN).unwrap_or(Posted::Unknown)
    }
    fn ask_old(&mut self, piece: u64, since: Option<Tip>) -> Result<OldOutputs, Unknown> {
        let (reply, answer) = sync_channel(1);
        self.events.try_send(Event::AskOld { piece, since, reply }).map_err(|_| Unknown)?;
        answer.recv_timeout(ANSWER_WITHIN).map_err(|_| Unknown)?
    }
}

impl View {
    pub(crate) fn wallet_status(&self) -> Status {
        // A provisional archive can remain visible in node diagnostics while
        // the GPU anchor is catching up. Do not present it as wallet data.
        let blocks = self.blocks.as_ref().filter(|_| !self.gpu_basis_pending);
        let (selected, confirmed_time) = self.selection();
        Status {
            level: match blocks {
                _ if self.waypoint.conflict() => Level::WaypointConflict,
                Some(blocks) if blocks.at_tip => Level::AtTip,
                Some(_) => Level::Behind,
                None => Level::Unknown,
            },
            tip: blocks.map(|blocks| Tip {
                height: blocks.height,
                hash: blocks.hash,
            }),
            // the wallet stands on blocks: a tip is named selected only
            // when the blocks have reached the selected tip of the headers
            selected: blocks
                .filter(|blocks| blocks.at_tip && selected && blocks.height == self.height && blocks.hash == self.hash)
                .map(|blocks| Tip {
                    height: blocks.height,
                    hash: blocks.hash,
                }),
            confirmed_time,
            k_conf: K_CONF,
            // the range proofs handed over are those the headers commit to
            rangeproofs_authenticated: blocks.is_some(),
            // nobody vouches for a development point
            provisional: self.gpu_basis_pending || self.point.provisional() || self.caveat,
        }
    }

    fn point_basis(&self) -> Result<(Tip, u64), String> {
        let status = self.wallet_status();
        let tip = status.selected.ok_or_else(|| POINT_UNSELECTED.to_string())?;
        if status.provisional {
            return Err(POINT_PROVISIONAL.to_string());
        }
        Ok((tip, self.generation))
    }

    pub(crate) fn check_point_request(&self, expected: (Tip, u64)) -> Result<(), String> {
        if self.point_basis()? != expected {
            return Err(POINT_CHANGED.to_string());
        }
        Ok(())
    }
}

impl ChainFeed for Feed {
    fn checkpoint_control(&mut self, request: &str) -> Result<String, String> {
        if request.is_empty() || request.len() > fly_paycore_chain_port::MAX_CHECKPOINT_CONTROL {
            return Err("invalid checkpoint request size".into());
        }
        // A status read waits no longer than any other question: while the
        // owner thread applies the kept blocks at a start it answers nothing,
        // and the wallet process, which asks on behalf of the window, must
        // not stand still for all of that time (0.4.9B).
        let data = serde_json::from_str::<serde_json::Value>(request)
            .map_err(|_| "invalid checkpoint request".to_string())?;
        let action = data.get("action").and_then(serde_json::Value::as_str);
        let status = action == Some("status");
        let (reply, answer) = sync_channel(1);
        if matches!(action, Some("peers" | "gszkr")) {
            let deadline = std::time::Instant::now()
                .checked_add(ANSWER_WITHIN)
                .ok_or_else(|| POINT_BUSY.to_string())?;
            self.events.try_send(Event::PeerPanel { data, deadline, reply })
                .map_err(|_| POINT_BUSY.to_string())?;
            return answer.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .map_err(|_| POINT_BUSY.to_string())?;
        }
        if self.events.try_send(Event::CheckpointControl { request: request.into(), reply }).is_err() {
            return self.unavailable_checkpoint(status, POINT_BUSY);
        }
        if matches!(action, Some("tx_observation" | "remove_waypoint" | "ack_retired_points" | "retry_genesis_transfer")) {
            answer.recv_timeout(ANSWER_WITHIN).unwrap_or_else(|_| Err(POINT_BUSY.into()))
        } else if status {
            answer.recv_timeout(ANSWER_WITHIN).unwrap_or_else(|_| self.unavailable_checkpoint(true, POINT_BUSY))
        } else {
            // Unlike a status read, this may verify all 420 samples and synchronize a file.
            answer.recv().unwrap_or_else(|_| self.unavailable_checkpoint(false, "checkpoint worker stopped"))
        }
    }
    fn status(&mut self) -> Option<Status> {
        Some(self.view().wallet_status())
    }
    fn next(&mut self, at: Option<Tip>) -> Result<Step, Unknown> {
        let (reply, answer) = sync_channel(1);
        self.events.try_send(Event::Ask { at, reply }).map_err(|_| Unknown)?;
        answer.recv_timeout(ANSWER_WITHIN).map_err(|_| Unknown)?
    }
    fn post(&mut self, tx: &[u8]) -> Posted {
        self.hand_over(tx, false)
    }
    fn post_direct(&mut self, tx: &[u8]) -> Posted {
        self.hand_over(tx, true)
    }
    fn problem(&mut self) -> Option<String> {
        Some(plain_problem(&describe(&self.view())))
    }
    fn old_outputs(&mut self, piece: u64) -> Result<OldOutputs, Unknown> {
        self.ask_old(piece, None)
    }
    fn old_outputs_since(&mut self, piece: u64, since: Tip) -> Result<OldOutputs, Unknown> {
        self.ask_old(piece, Some(since))
    }
    fn historical_kernel(&mut self, query: fly_paycore_chain_port::kernel::Query) -> Result<fly_paycore_chain_port::kernel::Answer, Unknown> {
        let (reply, answer) = sync_channel(1);
        self.events.try_send(Event::AskKernel { query, reply }).map_err(|_| Unknown)?;
        answer.recv_timeout(ANSWER_WITHIN).map_err(|_| Unknown)?
    }
    fn set_tor(&mut self, off: bool) -> bool {
        let (reply, answer) = sync_channel(1);
        if self.events.try_send(Event::Tor { off, reply }).is_err() {
            return false;
        }
        answer.recv_timeout(ANSWER_WITHIN).unwrap_or(false)
    }
    fn point(&mut self) -> Result<Vec<u8>, String> {
        let expected = self.view().point_basis()?;
        let (reply, answer) = sync_channel(1);
        self.events.try_send(Event::Point { expected, reply }).map_err(|_| POINT_BUSY.to_string())?;
        answer.recv_timeout(ANSWER_WITHIN).map_err(|_| POINT_BUSY.to_string())?
    }
}

/// Why no starting point is made while the tip is not selected.
pub const POINT_UNSELECTED: &str = "a starting point is made only when the tip is confirmed by public nodes; it is not yet";
/// Why none is made on top of what nobody vouches for.
pub const POINT_PROVISIONAL: &str = "a starting point is not made while what is confirmed is provisional: nobody vouches for the point this program started from, or a claim of more work went unsettled not long ago";
/// The node's thread did not take the question or did not answer in time.
pub const POINT_BUSY: &str = "the chain process is busy; ask again in a moment";
const POINT_CHANGED: &str = "the selected block or its public survey changed; request a new starting point";

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// K202: what the build knows of the history before its starting
    /// point is said last, after everything else, and a build without the
    /// proof says what it always said; in the longest text the program
    /// makes, the tip is still within the 240 characters.
    #[test]
    fn the_history_before_the_start_is_said_last() {
        let plain = View { ready: true, height: 9, start: 4, ..View::default() };
        let said = describe(&plain);
        assert!(!said.contains("history:"), "{said}");
        for words in [crate::node::HISTORY_SAMPLED, crate::node::HISTORY_EXTENDED, crate::node::HISTORY_OTHER_POINT, crate::node::HISTORY_REFUSED, crate::node::HISTORY_RECEIPT_GATED] {
            let with = describe(&View { history: Some(words), ..plain.clone() });
            assert_eq!(with, format!("{said}; {words}"));
            assert!(words.starts_with("history: ") && words.len() <= 40);
        }
        // while the stored headers are still verified, nothing is said of it yet
        assert_eq!(describe(&View { history: Some(crate::node::HISTORY_SAMPLED), ..View::default() }), "verifying the stored headers");
    }
    #[test]
    fn autonomous_status_names_the_checked_work_and_working_point() {
        let text = describe(&View {
            ready: true, height: 100, start: 80, work: 7654,
            point: crate::PointKind::Genesis,
            unselected: Some("tip freshness unknown".into()),
            history: Some("historical transactions not replayed"),
            ..View::default()
        });
        assert!(text.contains("headers verified to 100 from a local starting point: headers checked from network genesis (80); work=7654"));
        assert!(text.contains("tip freshness unknown") && text.contains("historical transactions not replayed"));
        assert!(text.len() <= 240);
    }
    use crate::node::BlocksView;
    use std::sync::{Arc, Mutex};

    fn status(view: View) -> Status {
        let (events, _inbox) = sync_channel(1);
        Feed::new(Arc::new(Mutex::new(view)), events).status().unwrap()
    }

    #[test]
    fn pending_gpu_archive_keeps_maturity_reason_and_withholds_cached_wallet_facts() {
        let reason = "coinbase maturity requires headers from height 100 at archive 1540";
        let view = View {
            ready: true, selected: true, gpu_basis_pending: true,
            problem: Some(reason.into()), blocks: Some(BlocksView { at_tip: true, ..Default::default() }),
            ..Default::default()
        };
        assert_eq!(describe(&view), reason);
        let status = view.wallet_status();
        assert!(matches!(status.level, Level::Unknown));
        assert!(status.provisional);
        assert!(status.tip.is_none() && status.selected.is_none() && !status.rangeproofs_authenticated);
    }

    /// K100: arriving blocks alone cannot replace a confirmed clock.
    #[test]
    fn wallet_selection_requires_a_current_confirmed_clock() {
        let view = View {
            ready: true,
            selected: true,
            caught_up: true,
            height: 101,
            hash: [7; 32],
            blocks: Some(BlocksView {
                at_tip: true,
                height: 101,
                hash: [7; 32],
                ..BlocksView::default()
            }),
            ..View::default()
        };
        let told = status(view);
        assert_eq!(told.confirmed_time, None);
        assert_eq!(told.selected, None);
        assert_eq!(told.tip, Some(Tip { height: 101, hash: [7; 32] }));
    }

    #[test]
    fn waypoint_conflict_vetoes_a_quorum_selected_wallet_tip_and_unattended_signing() {
        let clock = crate::node::clock_ms();
        let pin = Tip { height: 20, hash: [9; 32] };
        let current = Tip { height: 40, hash: [4; 32] };
        let mut view = View {
            selected: true, height: current.height, hash: current.hash,
            clock: Some(fly_chain_tips::time::Time { at: std::time::Instant::now(), low_ms: clock, high_ms: clock }),
            blocks: Some(BlocksView { at_tip: true, height: current.height, hash: current.hash, ..BlocksView::default() }),
            waypoint: crate::node::WaypointState::Matched(pin),
            ..View::default()
        };
        assert_eq!(view.wallet_status().selected, Some(current));
        view.waypoint = crate::node::WaypointState::Conflict(pin);
        let status = view.wallet_status();
        assert!(status.confirmed_time.is_some());
        assert_eq!(status.selected, None);
        assert_eq!(status.level, Level::WaypointConflict);
    }

    /// The wallet stands on blocks. A header whose block cannot be applied
    /// (one that names sizes its block does not have, for instance: the
    /// header rules cannot see that, the state refuses the block) may
    /// become the tip of the verified headers and even be allowed by the
    /// asking of public nodes, as a tip built on a confirmed one. The
    /// wallet is not told of a selected tip then: neither the header's,
    /// which it has no block for, nor the last block's, which is not the
    /// tip.
    #[test]
    fn a_header_without_its_block_is_never_the_wallets_selected_tip() {
        let header = (101u64, [7u8; 32]);
        let below = BlocksView {
            height: 100,
            hash: [6; 32],
            at_tip: false,
            ..BlocksView::default()
        };
        let now_ms = crate::node::clock_ms();
        let view = View {
            clock: Some(fly_chain_tips::time::Time {
                at: std::time::Instant::now(), low_ms: now_ms, high_ms: now_ms,
            }),
            ready: true,
            height: header.0,
            hash: header.1,
            caught_up: true,
            selected: true,
            blocks: Some(below.clone()),
            ..View::default()
        };
        let told = status(view.clone());
        assert_eq!(told.selected, None);
        assert_eq!(told.level, Level::Behind);
        assert_eq!(told.tip, Some(Tip { height: 100, hash: [6; 32] }));

        // not even if the blocks were said to be at the tip: the block
        // named has to be the header selected
        let claimed = View {
            blocks: Some(BlocksView { at_tip: true, ..below }),
            ..view.clone()
        };
        assert_eq!(status(claimed).selected, None);

        // nor while a connected node names more work than is verified
        let more_named = View {
            blocks: Some(BlocksView {
                height: header.0,
                hash: header.1,
                at_tip: false,
                ..BlocksView::default()
            }),
            ..view.clone()
        };
        assert_eq!(status(more_named).selected, None);

        // the block of the selected header applied: selected
        let applied = View {
            blocks: Some(BlocksView {
                height: header.0,
                hash: header.1,
                at_tip: true,
                ..BlocksView::default()
            }),
            ..view.clone()
        };
        assert_eq!(status(applied).selected, Some(Tip { height: 101, hash: [7; 32] }));

        // the blocks at the tip of the headers, the asking not through
        let unasked = View {
            selected: false,
            blocks: Some(BlocksView {
                height: header.0,
                hash: header.1,
                at_tip: true,
                ..BlocksView::default()
            }),
            ..view
        };
        assert_eq!(status(unasked).selected, None);
    }

    /// K188: the node's thread is asked for the record of a starting
    /// point only while the wallet is told of a selected tip that is not
    /// provisional; otherwise the reason is given and nothing is asked.
    /// No answer from the thread is "busy", never a point.
    /// A question about the checkpoint status does not wait for an owner
    /// thread that is busy; anything that changes the checkpoint does.
    #[test]
    fn a_status_read_does_not_wait_for_a_busy_owner() {
        let (events, inbox) = sync_channel(2);
        let mut feed = Feed::new(Arc::new(Mutex::new(View::default())), events);
        let owner = std::thread::spawn(move || {
            // busy for longer than a status read waits, then answering both in turn
            std::thread::sleep(ANSWER_WITHIN + Duration::from_millis(500));
            let mut answered = 0;
            while let Ok(Event::CheckpointControl { request, reply }) = inbox.recv_timeout(Duration::from_secs(2)) {
                let _ = reply.try_send(Ok(request));
                answered += 1;
            }
            answered
        });
        let began = std::time::Instant::now();
        assert_eq!(feed.checkpoint_control(r#"{"action":"status"}"#), Err(POINT_BUSY.to_string()));
        assert!(began.elapsed() < ANSWER_WITHIN + Duration::from_millis(400), "{:?}", began.elapsed());
        // the change waits for the owner however long it takes
        assert_eq!(feed.checkpoint_control(r#"{"action":"export"}"#), Ok(r#"{"action":"export"}"#.to_string()));
        // a small change does not: the wallet, and its lock, would stand still
        assert_eq!(feed.checkpoint_control(r#"{"action":"remove_waypoint"}"#), Ok(r#"{"action":"remove_waypoint"}"#.to_string()));
        // and a status read is answered as before when the owner is there
        assert_eq!(feed.checkpoint_control(r#"{"action":"status"}"#), Ok(r#"{"action":"status"}"#.to_string()));
        assert_eq!(owner.join().unwrap(), 4);
    }

    #[test]
    fn a_queued_replacement_expires_before_the_owner_can_start_it() {
        let (events, inbox) = sync_channel(1);
        let mut feed = Feed::new(Arc::new(Mutex::new(View::default())), events);
        let owner = std::thread::spawn(move || {
            let Event::PeerPanel { data, deadline, reply } = inbox.recv().unwrap() else {
                panic!("wrong queue for peer request");
            };
            assert_eq!(data["replace"], true);
            std::thread::sleep(ANSWER_WITHIN + Duration::from_millis(500));
            assert!(std::time::Instant::now() >= deadline);
            assert!(reply.try_send(Ok(String::new())).is_err());
        });
        assert_eq!(feed.checkpoint_control(r#"{"action":"peers","replace":true}"#), Err(POINT_BUSY.into()));
        owner.join().unwrap();
    }

    #[test]
    fn a_starting_point_is_made_only_of_a_selected_tip_that_is_vouched_for() {
        let now_ms = crate::node::clock_ms();
        let good = View {
            clock: Some(fly_chain_tips::time::Time {
                at: std::time::Instant::now(), low_ms: now_ms, high_ms: now_ms,
            }),
            ready: true,
            height: 101,
            hash: [7; 32],
            caught_up: true,
            selected: true,
            point: crate::PointKind::Release,
            blocks: Some(BlocksView {
                height: 101,
                hash: [7; 32],
                at_tip: true,
                ..BlocksView::default()
            }),
            ..View::default()
        };
        // what the thread is asked, and what comes of its answer
        let ask = |view: View, answers: bool| -> (Result<Vec<u8>, String>, bool) {
            let (events, inbox) = sync_channel(1);
            let mut feed = Feed::new(Arc::new(Mutex::new(view)), events);
            let node = std::thread::spawn(move || match inbox.recv_timeout(Duration::from_millis(300)) {
                Ok(Event::Point { expected, reply }) => {
                    assert_eq!(expected.0, Tip { height: 101, hash: [7; 32] });
                    if answers {
                        let _ = reply.try_send(Ok(b"record".to_vec()));
                    } else {
                        std::thread::sleep(ANSWER_WITHIN + Duration::from_millis(300));
                    }
                    true
                }
                _ => false,
            });
            let got = feed.point();
            (got, node.join().unwrap())
        };
        assert_eq!(ask(good.clone(), true), (Ok(b"record".to_vec()), true));
        let own = View { point: crate::PointKind::Own, ..good.clone() };
        assert_eq!(ask(own, true), (Ok(b"record".to_vec()), true));

        // Events ahead of the request are handled by the owner before it
        // checks this basis, including a new survey of the very same block.
        let expected = good.point_basis().unwrap();
        assert_eq!(good.check_point_request(expected), Ok(()));
        let renewed = View { generation: 2, ..good.clone() };
        assert_eq!(renewed.check_point_request(expected), Err(POINT_CHANGED.to_string()));
        let other = View {
            hash: [8; 32],
            blocks: Some(BlocksView { hash: [8; 32], ..good.blocks.clone().unwrap() }),
            ..good.clone()
        };
        assert_eq!(other.check_point_request(expected), Err(POINT_CHANGED.to_string()));
        let lost = View { selected: false, ..good.clone() };
        assert_eq!(lost.check_point_request(expected), Err(POINT_UNSELECTED.to_string()));
        let unsettled = View { caveat: true, ..good.clone() };
        assert_eq!(unsettled.check_point_request(expected), Err(POINT_PROVISIONAL.to_string()));

        let provisional = Err(POINT_PROVISIONAL.to_string());
        let development = View { point: crate::PointKind::Development, ..good.clone() };
        assert_eq!(ask(development, true), (provisional.clone(), false));
        let caveat = View { caveat: true, ..good.clone() };
        assert_eq!(ask(caveat, true), (provisional, false));

        let unselected = Err(POINT_UNSELECTED.to_string());
        let unasked = View { selected: false, ..good.clone() };
        assert_eq!(ask(unasked, true), (unselected.clone(), false));
        let no_time = View { clock: None, ..good.clone() };
        assert_eq!(ask(no_time, true), (unselected.clone(), false));
        let behind = View {
            blocks: Some(BlocksView { height: 100, hash: [6; 32], at_tip: false, ..BlocksView::default() }),
            ..good.clone()
        };
        assert_eq!(ask(behind, true), (unselected.clone(), false));
        let no_blocks = View { blocks: None, ..good.clone() };
        assert_eq!(ask(no_blocks, true), (unselected, false));

        // the thread took the question and said nothing
        assert_eq!(ask(good.clone(), false), (Err(POINT_BUSY.to_string()), true));
        // the thread has no room for the question
        let (events, _inbox) = sync_channel(1);
        events.try_send(Event::CheckedBodies(Arc::default())).unwrap();
        let mut feed = Feed::new(Arc::new(Mutex::new(good)), events);
        assert_eq!(feed.point(), Err(POINT_BUSY.to_string()));
    }
}
