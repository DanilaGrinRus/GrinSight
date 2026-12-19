//! Slint 1.19 emits topologically ordered sc_* modules. Keep the generator
//! unchanged, and split its output only at complete module boundaries.
use i_slint_compiler::generator::rust_code_formatter::write_formatted;
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use quote::ToTokens;
use std::collections::HashSet;
use std::{env, error::Error, fs, path::Path, str::FromStr};
use syn::{parse_quote, ImplItem, Item};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    env::set_var("CARGO_PKG_NAME", "fly-ui");
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)
        .with_debug_info(cfg!(feature = "layout-audit"))
        .with_bundled_translations("../../../lang")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("../../../ui/app.slint", config)?;
    let dir = env::var("OUT_DIR")?;
    split(Path::new(&dir))?;
    println!("cargo:directory={dir}");
    println!("cargo:rustc-env=FLY_LAYOUT_PART={dir}/base.rs");
    Ok(())
}

// A module that used to expose a member to its parent now also exposes
// it to the next internal crate. Never replace text inside a literal.
fn expose(input: TokenStream) -> TokenStream {
    let mut result = TokenStream::new();
    let mut after_pub = false;
    for token in input {
        if let TokenTree::Group(g) = token {
            if after_pub
                && g.delimiter() == Delimiter::Parenthesis
                && g.stream().to_string() == "super"
            {
                after_pub = false;
                continue;
            }
            let nested = Group::new(g.delimiter(), expose(g.stream()));
            result.extend([TokenTree::Group(nested)]);
            after_pub = false;
        } else {
            after_pub = matches!(&token, TokenTree::Ident(id) if id == "pub");
            result.extend([token]);
        }
    }
    result
}

// Global implementations mention the window handles, and belong to
// the final crate. The actual globals, types and assets are shared.
fn shared(body: &str) -> Result<(String, String)> {
    let mut common = Vec::new();
    let mut windows = Vec::new();
    for mut item in syn::parse_file(body)?.items {
        let mut dest = &mut common;
        match &mut item {
            Item::Struct(s) => {
                s.vis = parse_quote!(pub);
                for field in &mut s.fields {
                    field.vis = parse_quote!(pub);
                }
            }
            Item::Static(s) => s.vis = parse_quote!(pub),
            Item::Const(c) => c.vis = parse_quote!(pub),
            Item::Impl(i) => {
                if let Some((_, path, _)) = &i.trait_ {
                    if path
                        .segments
                        .last()
                        .is_some_and(|part| part.ident == "Global")
                    {
                        dest = &mut windows;
                    }
                } else {
                    for method in &mut i.items {
                        if let ImplItem::Fn(f) = method {
                            f.vis = parse_quote!(pub);
                        }
                    }
                }
            }
            _ => {}
        }
        write_formatted(&item.into_token_stream(), &mut *dest)?;
        dest.push(b'\n');
    }
    Ok((String::from_utf8(common)?, String::from_utf8(windows)?))
}

fn cut<'a>(s: &'a str, marker: &str) -> Result<(&'a str, &'a str)> {
    Ok(s.split_at(
        s.find(marker)
            .ok_or_else(|| format!("unexpected Slint layout, missing {marker}"))?,
    ))
}

// Slint already emits short lines. In its ordinary output only visibility
// needs changing. If a quote can be escaped, a raw delimiter can contain
// quotes, or comments can change quote pairing, use the full token path.
fn simple_visibility(module: &str) -> bool {
    if ["//", "/*", "\\\"", "'\"", "r#\"", "r##"]
        .iter()
        .any(|marker| module.contains(*marker))
    {
        return false;
    }
    let mut literal = false;
    for piece in module.split('"') {
        if literal && piece.contains("super") {
            return false;
        }
        literal = !literal;
    }
    // An even number of quotes produces an odd number of pieces.
    literal
}

fn emit_component(name: &str, module: &str, out: &mut Vec<u8>) -> Result<()> {
    if simple_visibility(module) {
        // Slint can wrap the visibility at any token boundary. Keep line
        // breaks outside the qualifier and leave super:: paths untouched.
        let mut start = 0;
        for (pos, _) in module.match_indices("super") {
            let before = module[..pos].trim_end();
            let Some(prefix) = before.strip_suffix('(') else { continue };
            let Some(head) = prefix.trim_end().strip_suffix("pub") else { continue };
            if !head.is_empty() && !head.ends_with(char::is_whitespace) {
                continue;
            }
            let after = module[pos + "super".len()..].trim_start();
            let Some(rest) = after.strip_prefix(')') else { continue };
            out.extend_from_slice(&module.as_bytes()[start..head.len()]);
            out.extend_from_slice(b"pub ");
            start = module.len() - rest.len();
        }
        out.extend_from_slice(&module.as_bytes()[start..]);
        return Ok(());
    }
    let tokens = expose(TokenStream::from_str(module)?);
    let start = out.len();
    write_formatted(&tokens, &mut *out)?;
    let rendered = std::str::from_utf8(&out[start..])?;
    if TokenStream::from_str(rendered)?.to_string() != tokens.to_string() {
        return Err(format!("Slint component changed while formatting {name}").into());
    }
    Ok(())
}

fn split(dir: &Path) -> Result<()> {
    let generated = fs::read_to_string(dir.join("app.rs"))?;
    let (start, components) = cut(&generated, "     mod sc_")?;
    let last = components
        .rfind("\n     use sc_")
        .ok_or("missing component import")?;
    let (components, rest) =
        components.split_at(last + components[last..].find(";\n").ok_or("bad import")? + 2);
    let (windows, shared_tail) = cut(rest, "     pub struct SharedGlobals ")?;
    let (shared_tail, exports) = cut(
        shared_tail,
        "\n     }\n # [allow (unused_imports)] pub use slint_generated",
    )?;
    let (header, declarations) = cut(start, "     # [derive ")?;
    let (common, impls) = shared(&format!("{declarations}\n{shared_tail}"))?;
    if impls.is_empty() {
        return Err("missing global implementations".into());
    }

    let mut seen = HashSet::new();
    let mut previous = "";
    let mut chunks = components;
    for (i, name) in ["base", "panels", "sheets"].into_iter().enumerate() {
        let mut out = Vec::from(header.as_bytes());
        out.extend_from_slice(previous.as_bytes());
        if i == 0 {
            out.extend_from_slice(common.as_bytes());
        }
        let before = chunks.len();
        let target = before / (3 - i);
        while !chunks.is_empty() && (i == 2 || before - chunks.len() < target) {
            let (module, import) = cut(chunks, "\n     use sc_")?;
            let (import, next) = import.split_once(";\n").ok_or("missing use")?;
            if !module.starts_with("     mod sc_") || !import.ends_with(" :: * ") {
                return Err("unrecognized Slint component".into());
            }
            let name = module
                .trim_start()
                .strip_prefix("mod ")
                .and_then(|m| m.split_whitespace().next())
                .ok_or("missing Slint component name")?;
            if !seen.insert(name) || import.trim() != format!("use {name} :: *") {
                return Err(format!("duplicate or mismatched Slint component {name}").into());
            }
            emit_component(name, module, &mut out)?;
            out.extend_from_slice(b"\npub ");
            out.extend_from_slice(import.trim().as_bytes());
            out.extend_from_slice(b";\n");
            chunks = next;
        }
        if chunks.len() == before {
            return Err("empty Slint stage".into());
        }
        out.extend_from_slice(b"}\npub use self::slint_generatedApp::*;\n");
        fs::write(dir.join(format!("{name}.rs")), out)?;
        previous = [
            "pub use fly_ui_base::*;\n",
            "pub use fly_ui_panels::*;\n",
            "pub use fly_ui_sheets::*;\n",
        ][i];
    }
    fs::write(
        dir.join("windows.rs"),
        format!("{header}{previous}{impls}{windows}{exports}"),
    )?;
    Ok(())
}
