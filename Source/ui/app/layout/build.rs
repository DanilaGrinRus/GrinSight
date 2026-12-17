use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    if cfg!(feature = "staged-layout") {
        let dir = std::env::var("DEP_FLY_UI_SHEETS_DIRECTORY")?;
        println!("cargo:rustc-env=SLINT_INCLUDE_GENERATED={dir}/windows.rs");
        println!("cargo:rerun-if-changed=build.rs");
        return Ok(());
    }
    // Slint 1.19 reads the gettext domain from this variable. Set it only in
    // this single-threaded build script, before starting Slint. Watching the
    // original catalogues keeps generated files out of Cargo's input list.
    std::env::set_var("CARGO_PKG_NAME", "fly-ui");
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)
        .with_debug_info(cfg!(feature = "layout-audit"))
        .with_bundled_translations("../lang")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("../ui/app.slint", config)?;
    Ok(())
}
