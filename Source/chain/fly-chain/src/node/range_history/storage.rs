//! Whether the owner of this profile made range proofs a condition.
use super::Policy;
use crate::files::{read_whole, store};
use crate::node::invalid_data as invalid;
use std::{io, path::Path};

const POLICY: &str = "range-policy-v1.txt";
const FLOOR: &str = "range-policy-v1.lock";
fn read(root: &Path, file: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
    read_whole(&root.join(file), limit)
}

// Preserve a mandatory first choice independently of the editable policy.
// Loss of the editable file cannot silently select the legacy default.
pub(super) fn policy(root: &Path) -> io::Result<Policy> {
    let saved = read(root, FLOOR, 32)?;
    let configured = read(root, POLICY, 32)?;
    let requested = match configured.as_deref() {
        None if saved.is_none() => return Ok(Policy::Optional),
        Some(bytes) => std::str::from_utf8(bytes).map_err(|_| invalid())?.trim(),
        None => return Err(invalid()),
    };
    let choice = match requested {
        "optional" if saved.is_none() => return Ok(Policy::Optional),
        "required" => Policy::Required,
        "native" => Policy::Native,
        _ => return Err(invalid()),
    };
    match saved {
        Some(bytes) if bytes != requested.as_bytes() => return Err(invalid()),
        None => store(root, FLOOR, requested.as_bytes(), false)?,
        _ => {}
    }
    Ok(choice)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn policy_never_falls_back_after_required() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        assert_eq!(policy(root)?, Policy::Optional);
        fs::write(root.join(POLICY), "required\n")?;
        assert_eq!(policy(root)?, Policy::Required);
        fs::write(root.join(POLICY), "optional")?;
        assert!(policy(root).is_err());
        fs::write(root.join(POLICY), "native")?;
        assert!(policy(root).is_err());
        fs::remove_file(root.join(POLICY))?;
        assert!(policy(root).is_err());
        Ok(())
    }
}
