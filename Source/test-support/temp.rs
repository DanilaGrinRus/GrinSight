//! A directory of its own for one test, removed when the test ends.
//! The parent module brings `Checked` and `TestResult` into scope.
use super::{Checked, TestResult};
use std::path::PathBuf;

pub struct Temp(pub PathBuf);
impl Temp {
    /// `<prefix>-<tag>-<random number>` in the system's temporary folder, with
    /// the directory `sub` in it if one is named. Each suite calls this from
    /// its own `new(tag)`; leftovers are recognised by the prefix.
    pub fn make(prefix: &str, tag: &str, sub: Option<&str>) -> TestResult<Temp> {
        let mut r = [0u8; 8];
        getrandom::getrandom(&mut r).checked()?;
        let p = std::env::temp_dir().join(format!("{prefix}-{tag}-{}", u64::from_le_bytes(r)));
        let first = match sub {
            Some(sub) => p.join(sub),
            None => p.clone(),
        };
        std::fs::create_dir_all(first).checked()?;
        Ok(Temp(p))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
