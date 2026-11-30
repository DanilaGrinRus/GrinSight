use std::{fs, io, path::Path};

fn main() -> io::Result<()> {
    let source = Path::new("../../ui/app/src/lib.rs");
    println!("cargo:rerun-if-changed={}", source.display());
    let content = fs::read_to_string(source)?;
    let version = content
        .lines()
        .find_map(|line| {
            line.strip_prefix("pub const APP_VERSION: &str = \"")?
                .strip_suffix("\";")
        })
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 32
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase() || b == b'.')
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid GrinSight APP_VERSION"))?;
    println!("cargo:rustc-env=GRINSIGHT_PRODUCT_VERSION={version}");
    Ok(())
}
