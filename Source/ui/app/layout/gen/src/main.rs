//! `fly-ui-gen <ui/app> <parts> [--audit]`: compile the Slint files once and
//! lay the Rust code out as crates. A file is written only when its text has
//! changed, so Cargo rebuilds only what an edit really touched.
mod lexer;
mod plan;

use lexer::{print, Names, Printed};
use quote::ToTokens;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::{env, error::Error, fs, path::Path, time::Instant};
use syn::{parse_quote, Expr, ImplItem, Item};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const CRATES: usize = 48;
const LIMIT: usize = 3_500_000;

/// The parts that are worth several frontend threads each.
const LARGE: [&str; 3] = ["fly_ui_window_app", "fly_ui_base", "fly_ui"];

/// As RUSTC_WORKSPACE_WRAPPER in development builds: `<this> <rustc> <arguments>`.
/// The option is not stable yet, so it is opened for these crates alone and
/// must not be used for a release.
fn compile(rustc: &str, args: &[String]) -> Result<()> {
    let mut command = std::process::Command::new(rustc);
    command.args(args);
    let name = args.iter().position(|a| a == "--crate-name").and_then(|i| args.get(i + 1));
    if name.is_some_and(|n| LARGE.contains(&n.as_str())) {
        command.env("RUSTC_BOOTSTRAP", "1").args(["-Zunstable-options", "--jobs-frontend", "8"]);
    }
    // The handwritten crate is worth remembering between builds.
    if name.is_some_and(|n| n == "fly_ui") {
        if let Some(dir) = env::var_os("GRINSIGHT_UI_INCREMENTAL") {
            command.arg(format!("-Cincremental={}", Path::new(&dir).display()));
        }
    }
    std::process::exit(command.status()?.code().unwrap_or(1))
}

fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    if let [_, rustc, rest @ ..] = args.as_slice() {
        if Path::new(rustc).file_stem().is_some_and(|n| n == "rustc") {
            return compile(rustc, rest);
        }
    }
    let [_, app, parts, rest @ ..] = args.as_slice() else {
        return Err("usage: fly-ui-gen <ui/app> <parts> [--audit]".into());
    };
    let (app, parts) = (std::path::absolute(app)?, std::path::absolute(parts)?);
    let start = Instant::now();
    // Cargo gives these to a build script; Slint reads them.
    env::set_var("CARGO_PKG_NAME", "fly-ui");
    env::set_var("CARGO_MANIFEST_DIR", app.join("layout"));
    env::set_var("CARGO_CFG_TARGET_FAMILY", if cfg!(windows) { "windows" } else { "unix" });
    env::set_var("TARGET", if cfg!(windows) { "x86_64-pc-windows-msvc" } else { "x86_64-unknown-linux-gnu" });
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)
        .with_debug_info(rest.iter().any(|a| a == "--audit"))
        .with_bundled_translations(app.join("lang"))
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    fs::create_dir_all(&parts)?;
    // Nothing to do if this very program has seen the same files before.
    let seen = parts.join("inputs.txt");
    let mut inputs = format!("{rest:?}\n");
    let own = env::current_exe()?;
    for p in [&own, &app.join("ui"), &app.join("lang"), &app.join("images"), &app.join("fonts")] {
        fingerprint(p, &mut inputs)?;
    }
    if fs::read_to_string(&seen).is_ok_and(|old| old == inputs) {
        println!("unchanged {:.1}s", start.elapsed().as_secs_f32());
        return Ok(());
    }
    let _ = fs::remove_file(&seen);
    let raw = parts.join("app.rs");
    slint_build::compile_with_output_path(app.join("ui/app.slint"), &raw, config)?;
    let compiled = start.elapsed();
    let report = split(&fs::read_to_string(&raw)?, &parts)?;
    fs::write(seen, inputs)?;
    println!("slint {:.1}s split {:.1}s {report}", compiled.as_secs_f32(), (start.elapsed() - compiled).as_secs_f32());
    Ok(())
}

fn fingerprint(path: &Path, out: &mut String) -> Result<()> {
    if path.is_dir() {
        let mut inside = fs::read_dir(path)?.map(|e| e.map(|e| e.path())).collect::<std::io::Result<Vec<_>>>()?;
        inside.sort();
        return inside.iter().try_for_each(|p| fingerprint(p, out));
    }
    let hash = fs::read(path)?.iter().fold(0xcbf2_9ce4_8422_2325, |h: u64, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3));
    out.push_str(&format!("{hash:016x} {}\n", path.display()));
    Ok(())
}

fn cut<'a>(s: &'a str, marker: &str) -> Result<(&'a str, &'a str)> {
    Ok(s.split_at(s.find(marker).ok_or_else(|| format!("unexpected Slint layout, missing {marker}"))?))
}

fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

struct Shared {
    common: String,
    windows: String,
    names: Names,
    /// Text of each string's translations, in Slint's order
    strings: Vec<String>,
}

// Global implementations mention the window handles and belong to the last
// crate. The table of translations is taken apart: every crate keeps its own.
fn shared(body: &str) -> Result<Shared> {
    let mut s = Shared { common: String::new(), windows: String::new(), names: Names::default(), strings: Vec::new() };
    let mut table = false;
    for mut item in syn::parse_file(body)?.items {
        let mut last = false;
        match &mut item {
            Item::Struct(x) => {
                x.vis = parse_quote!(pub);
                for field in &mut x.fields {
                    field.vis = parse_quote!(pub);
                }
            }
            Item::Static(x) => {
                x.vis = parse_quote!(pub);
                let old = x.ident.to_string();
                if old.starts_with("SLINT_EMBEDDED_RESOURCE_") {
                    let name = format!("SLINT_RESOURCE_{:016X}", fnv(&x.expr.to_token_stream().to_string()));
                    if s.names.resources.values().any(|v| *v == name) {
                        return Err("the same resource twice".into());
                    }
                    s.names.resources.insert(old, name);
                }
            }
            Item::Const(x) if x.ident == "_SLINT_TRANSLATED_STRINGS" => {
                let Expr::Reference(r) = &*x.expr else { return Err("unknown translation table".into()) };
                let Expr::Array(a) = &*r.expr else { return Err("unknown translation table".into()) };
                s.strings = a.elems.iter().map(|e| e.to_token_stream().to_string()).collect();
                table = true;
                continue;
            }
            Item::Const(x) => x.vis = parse_quote!(pub),
            Item::Impl(i) => {
                if let Some((_, path, _)) = &i.trait_ {
                    last = path.segments.last().is_some_and(|p| p.ident == "Global");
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
        let dest = if last { &mut s.windows } else { &mut s.common };
        dest.push_str(&item.to_token_stream().to_string());
        dest.push('\n');
    }
    if !table || s.windows.is_empty() {
        return Err("missing translations or global implementations".into());
    }
    let mut seen: HashMap<u64, &str> = HashMap::new();
    for text in &s.strings {
        let hash = fnv(text);
        if seen.insert(hash, text).is_some_and(|other| other != text) {
            return Err("two translations share a name".into());
        }
        s.names.strings.push(format!("_T_{hash:016X}"));
    }
    Ok(s)
}

fn statics(used: &BTreeSet<usize>, s: &Shared) -> String {
    let lines: BTreeSet<String> = used
        .iter()
        .map(|i| format!("static {} : & [sp :: Option < & str >] = {} ;\n", s.names.strings[*i], s.strings[*i]))
        .collect();
    lines.into_iter().collect()
}

fn write(path: &Path, text: &str) -> Result<bool> {
    if fs::read(path).is_ok_and(|old| old == text.as_bytes()) {
        return Ok(false);
    }
    fs::create_dir_all(path.parent().ok_or("no folder")?)?;
    fs::write(path, text)?;
    Ok(true)
}

fn manifest(name: &str, deps: &[String]) -> String {
    let mut m = format!(
        "[package]\nname = \"fly-ui-{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\npublish = false\n\
         license = \"GPL-3.0-only\"\n\n[lib]\npath = \"lib.rs\"\ndoctest = false\ntest = false\n\n[dependencies]\n\
         slint = {{ version = \"=1.19.1\", default-features = false, features = [\"std\", \"compat-1-2\"] }}\n"
    );
    for d in deps {
        m.push_str(&format!("fly-ui-{d} = {{ path = \"../{d}\" }}\n"));
    }
    m
}

fn split(generated: &str, parts: &Path) -> Result<String> {
    let (start, components) = cut(generated, "     mod sc_")?;
    let last = components.rfind("\n     use sc_").ok_or("missing component import")?;
    let (components, rest) = components.split_at(last + components[last..].find(";\n").ok_or("bad import")? + 2);
    let (windows, tail) = cut(rest, "     pub struct SharedGlobals ")?;
    let (tail, exports) = cut(tail, "\n     }\n # [allow (unused_imports)] pub use slint_generated")?;
    let (header, declarations) = cut(start, "     # [derive ")?;
    let shared = shared(&format!("{declarations}\n{tail}"))?;
    let show = |text: &str| print(text, &shared.names);
    let header = show(header)?.text;

    // whole components, in Slint's own order
    let mut names: Vec<String> = Vec::new();
    let mut texts = Vec::new();
    let mut left = components;
    while !left.is_empty() {
        let (module, import) = cut(left, "\n     use sc_")?;
        let (import, next) = import.split_once(";\n").ok_or("missing use")?;
        let name = module
            .strip_prefix("     mod ")
            .and_then(|m| m.split_whitespace().next())
            .ok_or("unrecognized Slint component")?;
        if import.trim() != format!("use {name} :: *") || names.iter().any(|n| n == name) {
            return Err(format!("duplicate or mismatched Slint component {name}").into());
        }
        names.push(name.to_owned());
        texts.push(module);
        left = next;
    }
    let mut printed: Vec<Option<std::result::Result<Printed, String>>> = texts.iter().map(|_| None).collect();
    let size = texts.len().div_ceil(8);
    std::thread::scope(|scope| {
        for (from, to) in texts.chunks(size).zip(printed.chunks_mut(size)) {
            scope.spawn(|| from.iter().zip(to).for_each(|(a, b)| *b = Some(show(a))));
        }
    });
    let printed = printed.into_iter().map(|p| p.unwrap()).collect::<std::result::Result<Vec<_>, _>>()?;

    let mut own: HashMap<&str, usize> = HashMap::new();
    for (i, p) in printed.iter().enumerate() {
        for s in &p.structs {
            if own.insert(s, i).is_some_and(|old| old != i) {
                return Err(format!("two components define {s}").into());
            }
        }
    }
    let needs = |ids: &HashSet<String>| -> BTreeSet<usize> { ids.iter().filter_map(|i| own.get(i.as_str()).copied()).collect() };
    let mut deps = Vec::new();
    for (i, p) in printed.iter().enumerate() {
        let mut d = needs(&p.idents);
        d.remove(&i);
        if d.iter().any(|x| *x > i) {
            return Err(format!("{} uses a later component", names[i]).into());
        }
        deps.push(d);
    }
    let graph = plan::Graph { names, size: printed.iter().map(|p| p.text.len()).collect(), deps };

    // Keep yesterday's division while it still fits: a stable crate is a
    // reusable crate. A new component starts in a crate of its own.
    let file = parts.join("plan.txt");
    let old: HashMap<String, String> = fs::read_to_string(&file)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once(' ').map(|(a, b)| (a.to_owned(), b.to_owned())))
        .collect();
    let index: HashMap<&str, usize> = graph.names.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    let mut of: Vec<usize> = (0..graph.names.len()).collect();
    let mut leader: HashMap<&str, usize> = HashMap::new();
    let fresh = graph.names.iter().filter(|n| !old.contains_key(*n)).count();
    for (i, n) in graph.names.iter().enumerate() {
        if let Some(group) = old.get(n) {
            of[i] = *leader.entry(group).or_insert_with(|| index.get(group.as_str()).copied().unwrap_or(i));
        }
    }
    let mut kept = true;
    let order = match plan::ordered(&graph, &of) {
        Some(o) if fresh <= graph.names.len() / 10 => o,
        _ => {
            kept = false;
            of = plan::make(&graph, CRATES, LIMIT);
            plan::ordered(&graph, &of).ok_or("components need each other in a ring")?
        }
    };
    let title = |g: usize| {
        let n = graph.names[g].trim_start_matches("sc_").trim_end_matches("_root_1");
        format!("part-{}", n.to_lowercase().replace('_', "-"))
    };
    let titles: HashSet<String> = order.iter().map(|(g, _)| title(*g)).collect();
    if titles.len() != order.len() {
        return Err("two parts share a name".into());
    }
    write(&file, &graph.names.iter().zip(&of).map(|(n, g)| format!("{n} {}\n", graph.names[*g])).collect::<String>())?;

    let mut changed = Vec::new();
    let mut put = |name: &str, body: String, deps: Vec<String>| -> Result<()> {
        let a = write(&parts.join(name).join("Cargo.toml"), &manifest(name, &deps))?;
        if write(&parts.join(name).join("lib.rs"), &body)? || a {
            changed.push(name.to_owned());
        }
        Ok(())
    };
    let top = "#![deny(unsafe_code)]\n";
    let end = "}\npub use self::slint_generatedApp::*;\n";

    let common = show(&shared.common)?;
    let strings = statics(&common.strings, &shared);
    put("base", format!("{top}{header}{strings}{}{end}", common.text), Vec::new())?;

    let imports = |deps: &[String]| -> String {
        deps.iter().map(|d| format!("use fly_ui_{} :: *;\n", d.replace('-', "_"))).collect()
    };
    for (g, d) in &order {
        let mut on = vec!["base".to_owned()];
        on.extend(d.iter().map(|x| title(*x)));
        let members: Vec<usize> = (0..of.len()).filter(|i| of[*i] == *g).collect();
        let used: BTreeSet<usize> = members.iter().flat_map(|i| printed[*i].strings.iter().copied()).collect();
        let mut body = format!("{top}{header}{}{}", imports(&on), statics(&used, &shared));
        for i in members {
            body.push_str(&printed[i].text);
            body.push_str(&format!("pub use {} :: *;\n", graph.names[i]));
        }
        body.push_str(end);
        put(&title(*g), body, on)?;
    }

    // Windows that never mention each other are compiled side by side.
    let last = show(&format!("{}\n{windows}", shared.windows))?;
    let mut items = Vec::new();
    let mut from = 0;
    for end in &last.ends {
        items.push(show(&last.text[from..*end])?);
        from = *end;
    }
    if !last.text[from..].trim().is_empty() {
        return Err("unfinished item after the windows".into());
    }
    let mut home: HashMap<&str, usize> = HashMap::new();
    for (i, p) in items.iter().enumerate() {
        for s in &p.structs {
            if home.insert(s, i).is_some() {
                return Err(format!("two windows define {s}").into());
            }
        }
    }
    let mut set: Vec<usize> = (0..items.len()).collect();
    fn root(set: &mut [usize], mut i: usize) -> usize {
        while set[i] != i {
            set[i] = set[set[i]];
            i = set[i];
        }
        i
    }
    for (i, p) in items.iter().enumerate() {
        for other in p.idents.iter().filter_map(|n| home.get(n.as_str())) {
            let (a, b) = (root(&mut set, i), root(&mut set, *other));
            set[a.max(b)] = a.min(b);
        }
    }
    let mut windows_of: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
    for i in 0..items.len() {
        windows_of.entry(root(&mut set, i)).or_default().push(i);
    }
    let string_of: HashMap<&str, usize> = shared.names.strings.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    let mut handles = vec!["base".to_owned()];
    let mut widest = 0;
    for members in windows_of.values() {
        // named after its handle, the one struct that is not internal
        let handle = members
            .iter()
            .flat_map(|i| &items[*i].structs)
            .filter(|s| !s.starts_with("Inner") && home.contains_key(format!("Inner{s}").as_str()))
            .min()
            .ok_or("a window without a handle")?;
        let ids: HashSet<String> = members.iter().flat_map(|i| items[*i].idents.iter().cloned()).collect();
        let used = ids.iter().filter_map(|n| string_of.get(n.as_str()).copied()).collect();
        let mut on = vec!["base".to_owned()];
        on.extend(needs(&ids).iter().map(|i| title(of[*i])).collect::<BTreeSet<_>>());
        let mut body = format!("{top}{header}{}{}", imports(&on), statics(&used, &shared));
        for i in members {
            body.push_str(&items[*i].text);
        }
        body.push_str(end);
        widest = widest.max(body.len());
        let name = format!("window-{}", handle.to_lowercase());
        put(&name, body, on)?;
        handles.push(name);
    }
    let all = imports(&handles).replace("use fly_ui_", "pub use fly_ui_");
    let count = handles.len() - 1;
    put("windows", format!("{top}{header}{all}{}", show(exports)?.text), handles)?;

    // the longest chain is the floor for the build time
    let mut longest: HashMap<usize, usize> = HashMap::new();
    let weight = |g: usize| (0..of.len()).filter(|i| of[*i] == g).map(|i| graph.size[i]).sum::<usize>();
    for (g, d) in &order {
        let before = d.iter().map(|x| longest[x]).max().unwrap_or(0);
        longest.insert(*g, before + weight(*g));
    }
    let mb = |x: usize| x as f64 / 1e6;
    Ok(format!(
        "crates {} plan {} components {:.1} MB longest chain {:.1} MB base {:.1} MB windows {:.1} MB in {count}, largest {:.1} MB\nchanged {}: {}",
        order.len(),
        if kept { "kept" } else { "new" },
        mb(graph.size.iter().sum()),
        mb(longest.values().copied().max().unwrap_or(0)),
        mb(common.text.len()),
        mb(last.text.len()),
        mb(widest),
        changed.len(),
        changed.join(" ")
    ))
}
