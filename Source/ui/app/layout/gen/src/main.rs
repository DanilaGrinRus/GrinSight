//! `fly-ui-gen <ui/app> [--target <triple>] [--audit] [--locked | --divide]`: compile the
//! Slint files once and lay the Rust code out as crates in `layout/parts`.
//! A file is written only when its text has changed, so Cargo rebuilds only
//! what an edit really touched.
//!
//! The division into crates (plan.txt, the manifests and the size settings in
//! Source/Cargo.toml) is one for all systems and lives in git. The code itself
//! differs between systems and does not. `--locked` never touches the former;
//! `--divide` makes it again even if the old one still fits.
mod code;
#[path = "../../inputs.rs"]
mod inputs;
mod lexer;
mod plan;

use code::Code;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::{env, error::Error, fs, path::Path, time::Instant};

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
const CRATES: usize = 48;
const LIMIT: usize = 3_500_000;
const STYLES: [&str; 3] = ["fluent", "material", "cupertino"];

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
    const USAGE: &str = "usage: fly-ui-gen <ui/app> [--target <triple>] [--audit] [--locked | --divide]";
    let [_, app, rest @ ..] = args.as_slice() else { return Err(USAGE.into()) };
    let (mut audit, mut locked, mut divide) = (false, false, false);
    let mut target = if cfg!(target_vendor = "apple") { "apple" } else { "" };
    let mut rest = rest.iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--audit" => audit = true,
            "--locked" => locked = true,
            "--divide" => divide = true,
            "--target" => target = rest.next().ok_or(USAGE)?,
            _ => return Err(USAGE.into()),
        }
    }
    let app = std::path::absolute(app)?;
    let style = inputs::style(target);
    let parts = app.join("layout/parts");
    let start = Instant::now();
    // Cargo gives these to a build script; Slint reads them.
    env::set_var("CARGO_PKG_NAME", "fly-ui");
    env::set_var("CARGO_MANIFEST_DIR", app.join("layout"));
    env::set_var("CARGO_CFG_TARGET_FAMILY", if cfg!(windows) { "windows" } else { "unix" });
    // Nothing to do if this very program has seen the same files before.
    let seen = parts.join(format!("inputs-{style}.txt"));
    let own = inputs::hash(&fs::read(env::current_exe()?)?);
    let now = format!("generator {own:016x}\n{}", inputs::list(&app, audit)?);
    // A release does not take the word of a file that git does not know: it is written anew.
    let release = env::var_os("GRINSIGHT_RELEASE_SOURCE_TREE").is_some_and(|tree| !tree.is_empty());
    if !divide && !release && fs::read_to_string(&seen).is_ok_and(|old| old == now) {
        println!("{style}: unchanged {:.1}s", start.elapsed().as_secs_f32());
        return Ok(());
    }
    let _ = fs::remove_file(&seen);
    let code = slint(&app, style, audit)?;
    let mut division = Division::load(&parts)?;
    let why = division.misfit(&code).or(divide.then(|| "asked to".to_owned()));
    if let Some(why) = why {
        if locked {
            return Err(format!("{why}; run layout/generate.py without --locked and commit the new division").into());
        }
        println!("dividing again for all systems: {why}");
        let others: Vec<Code> = std::thread::scope(|scope| {
            let jobs: Vec<_> = STYLES
                .iter()
                .filter(|s| **s != style)
                .map(|s| scope.spawn(|| slint(&app, s, audit)))
                .collect();
            jobs.into_iter().map(|j| j.join().map_err(|_| "the generator stopped")?).collect::<Result<_>>()
        })?;
        let all: Vec<&Code> = std::iter::once(&code).chain(&others).collect();
        division = Division::make(&all, &division)?;
        division.save(&parts, &app.join("../../Cargo.toml"))?;
    }
    let changed = lay_out(&code, &division, &parts, style)?;
    fs::write(seen, now)?;
    println!("{style}: {} crates, changed {} in {:.1}s: {}", division.needs.len(), changed.len(), start.elapsed().as_secs_f32(), changed.join(" "));
    Ok(())
}

fn slint(app: &Path, style: &str, audit: bool) -> Result<Code> {
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)
        .with_style(style.to_owned())
        .with_debug_info(audit)
        .with_bundled_translations(app.join("lang"))
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    // Left in place: check.py compares the parts with it.
    let raw = app.join(format!("layout/parts/slint-{style}.rs"));
    slint_build::compile_with_output_path(app.join("ui/app.slint"), &raw, config).map_err(|e| e.to_string())?;
    Code::read(&fs::read_to_string(&raw)?, app)
}

fn write(path: &Path, text: &str) -> Result<bool> {
    if fs::read(path).is_ok_and(|old| old == text.as_bytes()) {
        return Ok(false);
    }
    fs::create_dir_all(path.parent().ok_or("no folder")?)?;
    fs::write(path, text)?;
    Ok(true)
}

/// Which component lives in which crate, and which crates each crate uses.
struct Division {
    /// component -> the component its crate is named after
    leader: BTreeMap<String, String>,
    needs: BTreeMap<String, BTreeSet<String>>,
}

fn title(leader: &str) -> String {
    let n = leader.trim_start_matches("sc_").trim_end_matches("_root_1");
    format!("part-{}", n.to_lowercase().replace('_', "-"))
}

fn dependency(line: &str) -> Option<&str> {
    line.strip_prefix("fly-ui-")?.split_once(" = { path").map(|(n, _)| n)
}

impl Division {
    fn load(parts: &Path) -> Result<Division> {
        let leader: BTreeMap<String, String> = fs::read_to_string(parts.join("plan.txt"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once(' ').map(|(a, b)| (a.to_owned(), b.to_owned())))
            .collect();
        let mut needs = BTreeMap::new();
        for entry in fs::read_dir(parts).into_iter().flatten() {
            let entry = entry?;
            if let Ok(m) = fs::read_to_string(entry.path().join("Cargo.toml")) {
                let on = m.lines().filter_map(dependency).map(str::to_owned).collect();
                needs.insert(entry.file_name().to_string_lossy().into_owned(), on);
            }
        }
        Ok(Division { leader, needs })
    }

    /// What this code needs from the division: crate -> crates.
    fn wanted(&self, code: &Code) -> Option<BTreeMap<String, BTreeSet<String>>> {
        let home = |c: &String| self.leader.get(c).map(|l| title(l));
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for c in &code.components {
            let own = home(&c.name)?;
            let on = c.needs.iter().map(home).collect::<Option<BTreeSet<_>>>()?;
            out.entry(own.clone()).or_default().extend(on.into_iter().filter(|x| *x != own));
        }
        for w in &code.windows {
            out.insert(w.name.clone(), w.needs.iter().map(home).collect::<Option<_>>()?);
        }
        out.values_mut().for_each(|on| {
            on.insert("base".into());
        });
        let mut all: BTreeSet<String> = code.windows.iter().map(|w| w.name.clone()).collect();
        all.insert("base".into());
        out.insert("windows".into(), all);
        out.insert("base".into(), BTreeSet::new());
        Some(out)
    }

    fn misfit(&self, code: &Code) -> Option<String> {
        if let Some(c) = code.components.iter().find(|c| !self.leader.contains_key(&c.name)) {
            return Some(format!("{} is a new component", c.name));
        }
        self.wanted(code)?.iter().find_map(|(name, on)| match self.needs.get(name) {
            None => Some(format!("{name} is a new crate")),
            Some(old) => on.difference(old).next().map(|n| format!("{name} now uses {n}")),
        })
    }

    /// Keep yesterday's groups while they still fit: a stable crate is a
    /// reusable crate. A new component starts in a crate of its own.
    fn make(all: &[&Code], old: &Division) -> Result<Division> {
        let mut size: BTreeMap<&str, usize> = BTreeMap::new();
        let mut deps: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for c in all.iter().flat_map(|c| &c.components) {
            let s = size.entry(&c.name).or_default();
            *s = c.text.len().max(*s);
            deps.entry(&c.name).or_default().extend(c.needs.iter().map(String::as_str));
        }
        // one order that suits every system
        let mut order: Vec<&str> = Vec::new();
        let mut placed: HashSet<&str> = HashSet::new();
        while order.len() < deps.len() {
            let before = order.len();
            for (name, on) in &deps {
                if !placed.contains(name) && on.iter().all(|d| placed.contains(d)) {
                    order.push(name);
                    placed.insert(name);
                }
            }
            if order.len() == before {
                return Err("components need each other in a ring".into());
            }
        }
        let index: HashMap<&str, usize> = order.iter().enumerate().map(|(i, n)| (*n, i)).collect();
        let graph = plan::Graph {
            size: order.iter().map(|n| size[n]).collect(),
            deps: order.iter().map(|n| deps[n].iter().map(|d| index[d]).collect()).collect(),
        };
        let mut of: Vec<usize> = (0..order.len()).collect();
        let mut first: HashMap<&str, usize> = HashMap::new();
        let fresh = order.iter().filter(|n| !old.leader.contains_key(**n)).count();
        for (i, n) in order.iter().enumerate() {
            if let Some(group) = old.leader.get(*n) {
                of[i] = *first.entry(group).or_insert_with(|| index.get(group.as_str()).copied().unwrap_or(i));
            }
        }
        if fresh > order.len() / 10 || plan::ordered(&graph, &of).is_none() {
            of = plan::make(&graph, CRATES, LIMIT);
            plan::ordered(&graph, &of).ok_or("components need each other in a ring")?;
        }
        let leader: BTreeMap<String, String> =
            order.iter().zip(&of).map(|(n, g)| ((*n).to_owned(), order[*g].to_owned())).collect();
        let leaders: BTreeSet<&String> = leader.values().collect();
        if leaders.iter().map(|l| title(l)).collect::<HashSet<_>>().len() != leaders.len() {
            return Err("two parts share a name".into());
        }
        let mut new = Division { leader, needs: BTreeMap::new() };
        for code in all {
            for (name, on) in new.wanted(code).ok_or("a component without a crate")? {
                new.needs.entry(name).or_default().extend(on);
            }
        }
        Ok(new)
    }

    fn save(&self, parts: &Path, workspace: &Path) -> Result<()> {
        for (name, on) in &self.needs {
            let mut m = format!(
                "[package]\nname = \"fly-ui-{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\npublish = false\n\
                 license = \"GPL-3.0-only\"\n\n[lib]\npath = \"lib.rs\"\ndoctest = false\ntest = false\n\n[dependencies]\n\
                 slint = {{ version = \"=1.19.1\", default-features = false, features = [\"std\", \"compat-1-2\"] }}\n"
            );
            on.iter().for_each(|d| m.push_str(&format!("fly-ui-{d} = {{ path = \"../{d}\" }}\n")));
            write(&parts.join(name).join("Cargo.toml"), &m)?;
            write(
                &parts.join(name).join("lib.rs"),
                "// Written by layout/generate.py, a file for each system's scroll bars.\n#![deny(unsafe_code)]\n\
                 #[cfg(target_os = \"android\")]\ninclude!(\"material.rs\");\n\
                 #[cfg(target_vendor = \"apple\")]\ninclude!(\"cupertino.rs\");\n\
                 #[cfg(not(any(target_os = \"android\", target_vendor = \"apple\")))]\ninclude!(\"fluent.rs\");\n",
            )?;
        }
        // A crate that is gone takes along only what was written here.
        for entry in fs::read_dir(parts)? {
            let entry = entry?;
            if entry.path().is_dir() && !self.needs.contains_key(&*entry.file_name().to_string_lossy()) {
                for file in ["Cargo.toml", "lib.rs", "fluent.rs", "material.rs", "cupertino.rs"] {
                    let _ = fs::remove_file(entry.path().join(file));
                }
                fs::remove_dir(entry.path())?;
            }
        }
        let text: String = self.leader.iter().map(|(n, g)| format!("{n} {g}\n")).collect();
        write(&parts.join("plan.txt"), &text)?;
        // the other styles were written for the division before
        for style in STYLES { let _ = fs::remove_file(parts.join(format!("inputs-{style}.txt"))); }
        // Generated code: built for size in a release, without debug data
        // and without rustc's per-item memory in development.
        const FROM: &str = "# fly-ui-gen writes from here\n";
        const TO: &str = "# fly-ui-gen writes to here\n";
        let old = fs::read_to_string(workspace)?.replace("\r\n", "\n");
        let (head, rest) = old.split_once(FROM).ok_or("no place for the size settings in Cargo.toml")?;
        let (_, tail) = rest.split_once(TO).ok_or("no place for the size settings in Cargo.toml")?;
        let names: Vec<String> =
            self.needs.keys().map(|n| format!("fly-ui-{n}")).chain(["fly-ui-layout".to_owned()]).collect();
        let mut new = format!("{head}{FROM}[profile.dev.package]\n");
        for n in &names {
            let units = if n == "fly-ui-window-app" { ", codegen-units = 256" } else { "" };
            new.push_str(&format!("{n} = {{ incremental = false, debug = 0{units} }}\n"));
        }
        new.push_str("\n[profile.release.package]\n");
        // One unit each keeps the copies of shared code that every crate gets few: smaller and not
        // slower, as the crates already run beside each other. The main window is waited for alone.
        for n in &names {
            let units = if n == "fly-ui-window-app" { "" } else { ", codegen-units = 1" };
            new.push_str(&format!("{n} = {{ opt-level = \"z\"{units} }}\n"));
        }
        write(workspace, &(new + TO + tail))?;
        println!("the division has changed: Cargo.lock follows with `cargo metadata --offline`");
        Ok(())
    }
}

fn lay_out(code: &Code, division: &Division, parts: &Path, style: &str) -> Result<Vec<String>> {
    let mut changed = Vec::new();
    for (name, on) in &division.needs {
        let uses = |word: &str| -> String {
            on.iter().map(|d| format!("{word} fly_ui_{} :: *;\n", d.replace('-', "_"))).collect()
        };
        let mut body = code.header.clone();
        if name == "windows" {
            body.push_str(&uses("pub use"));
            body.push_str(&code.exports);
        } else {
            body.push_str(&uses("use"));
            if name == "base" {
                body.push_str(&code.base);
            } else if let Some(w) = code.windows.iter().find(|w| w.name == *name) {
                body.push_str(&w.text);
            } else {
                let inside: Vec<_> =
                    code.components.iter().filter(|c| title(&division.leader[&c.name]) == *name).collect();
                let used = inside.iter().flat_map(|c| c.strings.iter().copied()).collect();
                body.push_str(&code::statics(used, &code.strings));
                for c in inside {
                    body.push_str(&format!("{}pub use {} :: *;\n", c.text, c.name));
                }
            }
            body.push_str("}\npub use self::slint_generatedApp::*;\n");
        }
        if write(&parts.join(name).join(format!("{style}.rs")), &body)? {
            changed.push(name.clone());
        }
    }
    Ok(changed)
}
