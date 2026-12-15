//! Validate historical replies on a disposable chain. Both the compact
//! genesis start and an imported start require the exact retained header.
use super::{io, BlockHeader, HeaderChain, MAX_BATCH};

pub(crate) fn extend(
    chain: &mut HeaderChain,
    target: &BlockHeader,
    mut headers: Vec<BlockHeader>,
    now: u64,
) -> io::Result<()> {
    let tip = chain.tip().height;
    headers.truncate(usize::try_from(target.height.saturating_sub(tip)).unwrap_or(usize::MAX));
    if headers.is_empty()
        || headers.len() > MAX_BATCH
        || !headers
            .iter()
            .enumerate()
            .all(|(i, h)| h.height == tip.saturating_add(1).saturating_add(i as u64))
        || chain.offer(&headers, now)?.bad.is_some()
        || chain.tip().height != tip.saturating_add(headers.len() as u64)
        || chain.switch_pending()
        || (chain.tip().height == target.height && chain.tip_header() != target)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid M3 continuation",
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap::checked::{Checked, TestResult};

    #[test]
    fn gap_requires_the_complete_local_header_and_contiguous_batches() -> TestResult {
        let headers = fly_chain_state::testkit::Source::thin(60).headers();
        let root = fly_chain_state::testkit::Temp::new("overlap");
        let (_, mut chain) =
            super::super::tests::installed(&root.0, headers.get(..=40).checked()?, 20)?;
        let target = headers.get(55).checked()?;
        let now = super::super::now();
        assert!(extend(&mut chain, target, vec![], now).is_err());
        assert!(extend(&mut chain, target, vec![target.clone()], now).is_err());
        let mut wrong = target.clone();
        wrong.output_mmr_size = wrong.output_mmr_size.saturating_add(1);
        extend(
            &mut chain,
            target,
            headers.get(41..48).checked()?.to_vec(),
            now,
        )
        .checked()?;
        extend(
            &mut chain,
            target,
            headers.get(48..55).checked()?.to_vec(),
            now,
        )
        .checked()?;
        assert!(extend(
            &mut chain,
            &wrong,
            headers.get(55..).checked()?.to_vec(),
            now
        )
        .is_err());
        assert_eq!(chain.tip_header(), target);
        Ok(())
    }
}
