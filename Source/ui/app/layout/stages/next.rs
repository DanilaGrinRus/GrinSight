use std::{env, error::Error};

fn main() -> Result<(), Box<dyn Error>> {
    let (previous, file) = match env!("CARGO_PKG_NAME") {
        "fly-ui-panels" => ("DEP_FLY_UI_BASE_DIRECTORY", "panels.rs"),
        "fly-ui-sheets" => ("DEP_FLY_UI_PANELS_DIRECTORY", "sheets.rs"),
        _ => return Err("unknown UI build stage".into()),
    };
    let dir = env::var(previous)?;
    println!("cargo:directory={dir}");
    println!("cargo:rustc-env=FLY_LAYOUT_PART={dir}/{file}");
    println!("cargo:rerun-if-changed=../next.rs");
    Ok(())
}
