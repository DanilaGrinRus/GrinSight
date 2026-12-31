//! The beginning of the header file, and the copies of it that earlier
//! versions left beside it.
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestResult};
#[path = "../../../test-support/temp.rs"]
mod temp;
use temp::Temp;

use fly_chain_headers::chain::{HeaderChain, OpenError, FILE_NAME};
use fly_chain_headers::{baked_point, Net};
use std::fs;

#[test]
fn a_short_prologue_is_replaced_and_its_old_copies_are_removed() -> TestResult {
    let t = Temp::make("fly-chain-headers", "prologue", None)?;
    let record = baked_point(Net::Main).checked()?.record;
    let open = || HeaderChain::open(&t.0, Net::Main, record).map(|(chain, opened)| (chain.replaced(), opened.kept, opened.cut_bytes));
    let file = t.0.join(FILE_NAME);
    let copies = ["headers.partial-464c5948.bak", "headers.partial-464c59484452310a.bak"];
    let others = ["headers.partial-.bak", "headers.partial-notes.bak", "headers.partial-46.txt", "my headers.partial-46.bak"];
    let folder = t.0.join("headers.partial-46.bak");
    let seen = |names: &[&str]| names.iter().filter(|name| t.0.join(name).exists()).count();
    fs::create_dir(&folder).checked()?;
    for name in copies.iter().chain(&others) {
        fs::write(t.0.join(name), b"FLYH").checked()?;
    }

    // Nothing is removed while the header file itself is not in order.
    fs::write(&file, b"OTHER").checked()?;
    assert_eq!(open().err(), Some(OpenError::OtherStart));
    assert_eq!((seen(&copies), seen(&others)), (2, 4));
    assert_eq!(fs::read(&file).checked()?, b"OTHER");
    fs::remove_file(&file).checked()?;

    assert_eq!(open(), Ok((None, 0, 0)));
    assert_eq!((seen(&copies), seen(&others)), (0, 4));
    assert!(folder.is_dir());
    let whole = fs::read(&file).checked()?;

    // The first bytes of the prologue alone: the whole one takes their place.
    for length in [4, 9, 48] {
        fs::write(&file, whole.get(..length).checked()?).checked()?;
        assert_eq!(open(), Ok((None, 0, 0)));
        assert_eq!(fs::read(&file).checked()?, whole);
        assert_eq!(seen(&copies), 0);
        assert!(!fs::read_dir(&t.0).checked()?.flatten().any(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with("headers.partial-4") && name.ends_with(".bak") && entry.path() != folder
        }));
    }
    Ok(())
}
