//! The signs on three days of the main network: 4446 consecutive headers
//! from the development starting point, as the program verified them on
//! 22 November 2026 (height, time, total work). No sign fires at any
//! moment of those days; then the same chain is cut over to what somebody
//! with a part of the network's power could have mined, and the signs
//! fire within the hour.
use fly_chain_tips::signs::{deficit, drop, lag, slow_hour, Sign, DROP_WINDOW};

#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};

struct Block {
    height: u64,
    time: u64,
    work: u64,
}

fn chain() -> TestResult<Vec<Block>> {
    include_str!("data/mainnet-4113930-4118375.csv")
        .lines()
        .map(|line| {
            let mut fields = line.split(',');
            Ok(Block {
                height: fields.next().checked()?.parse().checked()?,
                time: fields.next().checked()?.parse().checked()?,
                work: fields.next().checked()?.parse().checked()?,
            })
        })
        .collect()
}

fn at(seconds: u64) -> (u64, u64) {
    let millis = seconds.saturating_mul(1000);
    (millis.saturating_sub(2000), millis)
}

#[test]
fn three_days_of_the_main_network_fire_nothing() -> TestResult {
    let chain = chain()?;
    assert_eq!(chain.len(), 4446);
    let start = chain.first().checked()?;
    assert_eq!((start.height, chain.last().checked()?.height), (4_113_930, 4_118_375));
    let times: Vec<u64> = chain.iter().map(|b| b.time).collect();
    let work: Vec<u64> = chain.iter().map(|b| b.work).collect();
    let mut told = (0usize, 0usize);
    for (tip, block) in chain.iter().enumerate() {
        // Every tip is looked at twice: the moment it came, and the last
        // second before the next block - when it was oldest.
        let next = chain.get(tip.saturating_add(1)).map_or(block.time.saturating_add(60), |b| b.time);
        for now in [block.time, next.max(block.time.saturating_add(1)).saturating_sub(1)] {
            let now = at(now);
            assert_eq!(lag(block.time, now), Sign::Clear, "lag at {tip}");
            assert_eq!(deficit(start.height, start.time, block.height, now), Sign::Clear, "deficit at {tip}");
            match slow_hour(times.get(..=tip).checked()?, now) {
                Some(sign) => {
                    assert_eq!(sign, Sign::Clear, "hour at {tip}");
                    told.0 = told.0.saturating_add(1);
                }
                None => assert!(tip < 60),
            }
            match drop(work.get(..=tip).checked()?) {
                Some(sign) => {
                    assert_eq!(sign, Sign::Clear, "drop at {tip}");
                    told.1 = told.1.saturating_add(1);
                }
                None => assert!(tip < 2 * DROP_WINDOW),
            }
        }
    }
    // The signs that need history had it for most of the three days.
    assert!(told.0 > 8700 && told.1 == 2 * (4446 - 2 * DROP_WINDOW));
    Ok(())
}

#[test]
fn a_chain_mined_with_a_tenth_of_the_power() -> TestResult {
    // From some block on, the program is shown blocks of somebody with a
    // tenth of the network's power: one in ten minutes, same difficulty.
    let chain = chain()?;
    let start = chain.first().checked()?;
    let fork_at = 3000;
    let fork = chain.get(fork_at).checked()?;
    let prefix = chain.get(..=fork_at).checked()?;
    let mut times: Vec<u64> = prefix.iter().map(|b| b.time).collect();
    let mut height = fork.height;
    let mut fired_after = None;
    for block in 1..=40u64 {
        let time = fork.time.saturating_add(block.saturating_mul(600));
        times.push(time);
        height = height.saturating_add(1);
        let now = at(time);
        // The tip is never old and the chain is not yet far behind...
        assert_eq!(lag(time, now), Sign::Clear);
        assert_eq!(deficit(start.height, start.time, height, now), Sign::Clear);
        // ...but the hour is thin.
        if fired_after.is_none() && slow_hour(&times, now) == Some(Sign::Fired) {
            fired_after = Some(block);
        }
    }
    // Before the fourth block of the other chain - forty minutes in.
    assert_eq!(fired_after, Some(4));

    // With half the power: a block in two minutes. An hour of those is
    // just enough, and the sign stays clear; what gives this chain away
    // is that it falls behind - twelve hours short after a day.
    let mut times: Vec<u64> = prefix.iter().map(|b| b.time).collect();
    let mut height = fork.height;
    let mut short_after = None;
    for block in 1..=1000u64 {
        let time = fork.time.saturating_add(block.saturating_mul(120));
        times.push(time);
        height = height.saturating_add(1);
        if block > 30 {
            assert_eq!(slow_hour(&times, at(time)), Some(Sign::Clear));
        }
        if short_after.is_none() && deficit(start.height, start.time, height, at(time)) == Sign::Fired {
            short_after = Some(block);
        }
    }
    assert!(matches!(short_after, Some(700..=760)), "{short_after:?}");
    Ok(())
}

#[test]
fn a_chain_that_stops() -> TestResult {
    // The program is shown nothing more: half an hour later the tip is
    // old, and two minutes after that the hour has thinned out too.
    let chain = chain()?;
    let times: Vec<u64> = chain.iter().map(|b| b.time).collect();
    let tip = chain.last().checked()?.time;
    let mut hour = None;
    let mut old = None;
    for minute in 0..=40u64 {
        let now = at(tip.saturating_add(minute.saturating_mul(60)));
        if hour.is_none() && slow_hour(&times, now) == Some(Sign::Fired) {
            hour = Some(minute);
        }
        if old.is_none() && lag(tip, now) == Sign::Fired {
            old = Some(minute);
        }
    }
    assert_eq!(old, Some(31));
    assert_eq!(hour, Some(33));
    Ok(())
}
