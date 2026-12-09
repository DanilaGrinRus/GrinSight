use super::gauge;

#[test]
fn the_scale_runs_from_the_start_of_the_opening_to_the_tip() {
    // at the tip from the start: a day of blocks, all of it checked
    assert_eq!(gauge(4_118_626, 4_118_626, 4_118_626), (4_117_186, 4_118_626, 1.0));
    // catching up from far behind: the scale starts where the wallet started
    let (from, tip, share) = gauge(4_000_000, 4_050_000, 4_100_000);
    assert_eq!((from, tip), (4_000_000, 4_100_000));
    assert!((share - 0.5).abs() < 1e-6);
    // a young chain and a wallet ahead of the chosen tip stay on the scale
    assert_eq!(gauge(10, 12, 11), (0, 11, 1.0));
}
