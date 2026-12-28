//! The window's code is written by `gen` before Cargo starts. Compiling code
//! made from other .slint files would ship an old window without a word.
mod inputs;

use std::{env, error::Error, fs, path::Path};

fn main() -> Result<(), Box<dyn Error>> {
    let here = env::var("CARGO_MANIFEST_DIR")?;
    let here = Path::new(&here);
    let app = here.parent().ok_or("no ui/app folder")?;
    let style = inputs::style(&env::var("TARGET")?);
    let seen = here.join(format!("parts/inputs-{style}.txt"));
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=inputs.rs");
    println!("cargo:rerun-if-changed={}", seen.display());
    for folder in inputs::FOLDERS {
        println!("cargo:rerun-if-changed={}", app.join(folder).display());
    }
    let audit = env::var_os("CARGO_FEATURE_LAYOUT_AUDIT").is_some();
    if !fs::read_to_string(&seen).is_ok_and(|old| inputs::list(app, audit).is_ok_and(|now| old.ends_with(&now))) {
        return Err(format!(
            "the window's code ({style}) is missing or older than its .slint files; run: python ui/app/layout/generate.py{}",
            if audit { " --audit" } else { "" }
        )
        .into());
    }
    Ok(())
}
