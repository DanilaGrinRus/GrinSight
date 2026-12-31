//! A header receipt supplies no UTXO data. Bind the archive's complete
//! header and its coinbase maturity window to the selected chain.
use fly_chain_headers::chain::HeaderChain;
use grin_core::core::BlockHeader;

pub(super) fn binds_archive(chain: &HeaderChain, archive: &BlockHeader) -> bool {
    let floor = super::maturity_floor(archive.height);
    !chain.switch_pending()
        && chain.hash_at(floor).is_some()
        && matches!(chain.header_at(archive.height), Ok(Some(header)) if header == *archive)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fly_chain_headers::{testkit::TestChain, Net};

    #[test]
    fn archive_needs_every_maturity_header_and_the_exact_selected_state(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut fixture = TestChain::new();
        fixture.mine(
            usize::try_from(fly_chain_headers::testkit::FIRST_START - fixture.tip().height)?,
            60,
        );
        let start = fixture.tip().height;
        let record = fixture.record(start);
        let maturity = grin_core::global::coinbase_maturity();
        fixture.mine(usize::try_from(maturity + 2)?, 60);
        let dir = tempfile::tempdir()?;
        let (mut selected, _) = HeaderChain::open(dir.path(), Net::Automated, &record)
            .map_err(|e| format!("opening test headers: {e:?}"))?;
        selected.offer(fixture.after(start), u64::MAX / 2)?;
        let first = selected
            .header_at(start)?
            .ok_or("starting header missing")?;
        assert!(!binds_archive(&selected, &first));
        assert!(binds_archive(&selected, fixture.tip()));
        let mut other = fixture.tip().clone();
        other.output_mmr_size += 1;
        assert!(!binds_archive(&selected, &other));
        Ok(())
    }
}
