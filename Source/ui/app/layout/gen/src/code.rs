//! Slint's Rust for one style, taken apart into whole components and windows.
use crate::lexer::{print, Names, Printed};
use crate::{inputs::hash, Result};
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use syn::{parse_quote, Expr, ExprLit, ImplItem, Item, Lit};

pub struct Window {
    pub name: String,
    pub text: String,
    pub needs: BTreeSet<String>,
}

pub struct Code {
    pub header: String,
    pub base: String,
    pub exports: String,
    /// In Slint's own order: a component uses only earlier ones
    pub components: Vec<Component>,
    pub windows: Vec<Window>,
    /// Lasting name and text of each string's translations
    pub strings: Vec<(String, String)>,
}

pub struct Component {
    pub name: String,
    pub text: String,
    pub needs: BTreeSet<String>,
    pub strings: BTreeSet<usize>,
}

struct Shared {
    common: String,
    windows: String,
    names: Names,
    /// Text of each string's translations, in Slint's order
    strings: Vec<String>,
}

fn cut<'a>(s: &'a str, marker: &str) -> Result<(&'a str, &'a str)> {
    Ok(s.split_at(s.find(marker).ok_or_else(|| format!("unexpected Slint layout, missing {marker}"))?))
}

/// `include_bytes!` with a path from the generated file, not from the disk's
/// root: the same sources give the same code in every folder.
fn relative(expr: &mut Expr, app: &Path) -> Result<()> {
    let Expr::Macro(m) = expr else { return Ok(()) };
    if m.mac.path.segments.last().is_none_or(|s| s.ident != "include_bytes") {
        return Ok(());
    }
    let ExprLit { lit: Lit::Str(path), .. } = m.mac.parse_body()? else { return Err("unknown resource path".into()) };
    let path = path.value();
    let inside = Path::new(&path).strip_prefix(app).map_err(|_| format!("a resource outside ui/app: {path}"))?;
    let inside = inside.to_str().ok_or("resource name")?.replace('\\', "/");
    let path = format!("../../../{inside}");
    m.mac.tokens = path.to_token_stream();
    Ok(())
}

// Global implementations mention the window handles and belong to the last
// crates. The table of translations is taken apart: every crate keeps its own.
fn shared(body: &str, app: &Path) -> Result<Shared> {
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
                    relative(&mut x.expr, app)?;
                    let name = format!("SLINT_RESOURCE_{:016X}", hash(x.expr.to_token_stream().to_string().as_bytes()));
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
        let hash = hash(text.as_bytes());
        if seen.insert(hash, text).is_some_and(|other| other != text) {
            return Err("two translations share a name".into());
        }
        s.names.strings.push(format!("_T_{hash:016X}"));
    }
    Ok(s)
}

/// The translations one crate needs. Two components of it may share a string.
pub fn statics(used: BTreeSet<usize>, strings: &[(String, String)]) -> String {
    let lines: BTreeSet<String> = used
        .into_iter()
        .map(|i| format!("static {} : & [sp :: Option < & str >] = {} ;\n", strings[i].0, strings[i].1))
        .collect();
    lines.into_iter().collect()
}

impl Code {
    pub fn read(generated: &str, app: &Path) -> Result<Code> {
        let (start, components) = cut(generated, "     mod sc_")?;
        let last = components.rfind("\n     use sc_").ok_or("missing component import")?;
        let (components, rest) = components.split_at(last + components[last..].find(";\n").ok_or("bad import")? + 2);
        let (windows, tail) = cut(rest, "     pub struct SharedGlobals ")?;
        let (tail, exports) = cut(tail, "\n     }\n # [allow (unused_imports)] pub use slint_generated")?;
        let (header, declarations) = cut(start, "     # [derive ")?;
        let shared = shared(&format!("{declarations}\n{tail}"), app)?;
        let show = |text: &str| print(text, &shared.names);
        let strings: Vec<(String, String)> = shared.names.strings.iter().cloned().zip(shared.strings).collect();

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
        let needs = |ids: &HashSet<String>| -> BTreeSet<usize> {
            ids.iter().filter_map(|i| own.get(i.as_str()).copied()).collect()
        };
        let mut wanted = Vec::new();
        for (i, p) in printed.iter().enumerate() {
            let mut d = needs(&p.idents);
            d.remove(&i);
            if d.iter().any(|x| *x > i) {
                return Err(format!("{} uses a later component", names[i]).into());
            }
            wanted.push(d.iter().map(|x| names[*x].clone()).collect());
        }

        let common = show(&shared.common)?;
        let base = statics(common.strings, &strings) + &common.text;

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
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for i in 0..items.len() {
            groups.entry(root(&mut set, i)).or_default().push(i);
        }
        let string_of: HashMap<&str, usize> =
            strings.iter().enumerate().map(|(i, (n, _))| (n.as_str(), i)).collect();
        let mut windows = Vec::new();
        for members in groups.values() {
            // named after its handle, the one struct that is not internal
            let handle = members
                .iter()
                .flat_map(|i| &items[*i].structs)
                .filter(|s| !s.starts_with("Inner") && home.contains_key(format!("Inner{s}").as_str()))
                .min()
                .ok_or("a window without a handle")?;
            let ids: HashSet<String> = members.iter().flat_map(|i| items[*i].idents.iter().cloned()).collect();
            let mut text = statics(ids.iter().filter_map(|n| string_of.get(n.as_str()).copied()).collect(), &strings);
            members.iter().for_each(|i| text.push_str(&items[*i].text));
            windows.push(Window {
                name: format!("window-{}", handle.to_lowercase()),
                text,
                needs: needs(&ids).iter().map(|i| names[*i].clone()).collect(),
            });
        }
        let components = names
            .into_iter()
            .zip(printed)
            .zip(wanted)
            .map(|((name, p), needs)| Component { name, text: p.text, needs, strings: p.strings })
            .collect();
        Ok(Code { header: show(header)?.text, base, exports: show(exports)?.text, components, windows, strings })
    }
}
