//! Slint prints one long token stream and wraps it by line length, so a
//! longer number moves line breaks in code that did not change. Here the
//! text is printed again with breaks that depend on the tokens alone.
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Default)]
pub struct Names {
    /// Position in Slint's table of translations -> lasting name
    pub strings: Vec<String>,
    /// Slint's numbered resource -> lasting name
    pub resources: HashMap<String, String>,
}

#[derive(Default)]
pub struct Printed {
    pub text: String,
    pub idents: HashSet<String>,
    pub structs: Vec<String>,
    pub strings: BTreeSet<usize>,
    /// Where each whole item ends in `text`
    pub ends: Vec<usize>,
}

struct Token<'a> {
    text: &'a str,
    spaced: bool,
    ident: bool,
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn quoted(s: &[u8], mut i: usize) -> Result<usize, String> {
    // i is just after the opening quote
    loop {
        match s.get(i) {
            Some(b'\\') => i += 2,
            Some(b'"') => return Ok(i + 1),
            Some(_) => i += 1,
            None => return Err("string without an end".into()),
        }
    }
}

fn tokens(text: &str) -> Result<Vec<Token<'_>>, String> {
    let s = text.as_bytes();
    let mut out = Vec::with_capacity(s.len() / 6);
    let (mut i, mut spaced) = (0, false);
    while i < s.len() {
        if s[i].is_ascii_whitespace() {
            spaced = true;
            i += 1;
            continue;
        }
        let start = i;
        let mut ident = false;
        if is_ident(s[i]) {
            while i < s.len() && is_ident(s[i]) {
                i += 1;
            }
            ident = true;
            if matches!(&text[start..i], "r" | "br" | "cr") {
                let hashes = s[i..].iter().take_while(|b| **b == b'#').count();
                if s.get(i + hashes) == Some(&b'"') {
                    let end = format!("\"{}", "#".repeat(hashes));
                    let from = i + hashes + 1;
                    i = from + text[from..].find(&end).ok_or("raw string without an end")? + end.len();
                    ident = false;
                } else if hashes == 1 {
                    i += 1;
                    while i < s.len() && is_ident(s[i]) {
                        i += 1;
                    }
                }
            }
        } else if s[i] == b'"' {
            i = quoted(s, i + 1)?;
        } else if s[i] == b'\'' {
            let next = text[i + 1..].chars().next().ok_or("lone quote")?;
            if next == '\\' {
                i += 3;
                i += text[i..].find('\'').ok_or("character without an end")? + 1;
            } else if s.get(i + 1 + next.len_utf8()) == Some(&b'\'') {
                i += 2 + next.len_utf8();
            } else {
                i += 1; // a lifetime
            }
        } else {
            if s[i] == b'/' && matches!(s.get(i + 1), Some(b'/' | b'*')) {
                return Err("unexpected comment in generated code".into());
            }
            i += 1;
        }
        out.push(Token { text: &text[start..i], spaced, ident });
        spaced = false;
    }
    Ok(out)
}

pub fn plain(ident: &str) -> &str {
    ident.strip_prefix("r#").unwrap_or(ident)
}

/// Print the code again. `pub (super)` becomes `pub`, because the parts now
/// live in different crates; numbers of strings and resources become names.
/// Slint counts its layout variables through the whole program; here each
/// piece counts its own, or one new row would rename the variables of all.
pub fn print(text: &str, names: &Names) -> Result<Printed, String> {
    let t = tokens(text)?;
    let mut p = Printed { text: String::with_capacity(text.len()), ..Default::default() };
    let at = |i: usize| t.get(i).map_or("", |x: &Token| x.text);
    let mut i = 0;
    let mut line_end = true;
    let mut depth = 0_i32;
    let mut layouts: HashMap<&str, usize> = HashMap::new();
    while i < t.len() {
        let tok = &t[i];
        if tok.spaced && !line_end {
            p.text.push(' ');
        }
        line_end = false;
        if tok.text == "_SLINT_TRANSLATED_STRINGS" {
            let index = at(i + 2).strip_suffix("usize").and_then(|n| n.parse::<usize>().ok());
            let (Some(index), "[", "]") = (index, at(i + 1), at(i + 3)) else {
                return Err("unknown use of the translation table".into());
            };
            p.text.push_str(names.strings.get(index).ok_or("translation out of range")?);
            p.strings.insert(index);
            i += 4;
            continue;
        }
        if let Some(name) = names.resources.get(tok.text) {
            p.text.push_str(name);
            i += 1;
            continue;
        }
        if let Some(number) = plain(tok.text).strip_prefix("layout_info_") {
            if number.bytes().all(|b| b.is_ascii_digit()) {
                let next = layouts.len();
                p.text.push_str(&format!("r#layout_info_{}", layouts.entry(number).or_insert(next)));
                i += 1;
                continue;
            }
        }
        p.text.push_str(tok.text);
        match tok.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            _ => {}
        }
        let whole = depth == 0 && (tok.text == ";" || tok.text == "}" && at(i + 1) != ";");
        if tok.ident {
            let name = plain(tok.text);
            if !p.idents.contains(name) {
                p.idents.insert(name.to_owned());
            }
            if tok.text == "struct" {
                p.structs.push(plain(at(i + 1)).to_owned());
            }
            if tok.text == "pub" && at(i + 1) == "(" && at(i + 2) == "super" && at(i + 3) == ")" {
                i += 4;
                continue;
            }
        }
        if matches!(tok.text, ";" | "{" | "}") && t.get(i + 1).is_some_and(|n| n.spaced) {
            p.text.push('\n');
            line_end = true;
        }
        if whole {
            p.ends.push(p.text.len());
        }
        i += 1;
    }
    p.text.push('\n');
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str, n: &Names) -> String {
        print(s, n).unwrap().text
    }

    #[test]
    fn line_breaks_do_not_depend_on_wrapping() {
        let n = Names::default();
        assert_eq!(text("a :: b (1 , \n   2) ; c", &n), text("a ::\n b (1 , 2)\n ; c", &n));
    }

    #[test]
    fn literals_stay_whole() {
        let n = Names::default();
        let s = r####"f ("pub (super)  \" // x" , 'a' , '\'' , '"' , r#type , r#"a "  b"# , & 'static str)"####;
        assert_eq!(text(s, &n), format!("{s}\n"));
    }

    #[test]
    fn visibility_opens_and_paths_stay() {
        let n = Names::default();
        assert_eq!(text("pub (\n super) x : super :: y , pub z", &n), "pub x : super :: y , pub z\n");
    }

    #[test]
    fn items_end_where_their_brackets_close() {
        let p = print("use a :: { b , c } ; impl x { fn y () { \"}\" ; } } const z : u8 = { 1 } ;", &Names::default()).unwrap();
        let mut from = 0;
        let items: Vec<&str> = p.ends.iter().map(|e| { let x = p.text[from..*e].trim(); from = *e; x }).collect();
        assert_eq!(items.len(), 3);
        assert!(items[0].ends_with("} ;") || items[0].ends_with("}\n;"));
        assert!(items[1].starts_with("impl") && items[2].starts_with("const"));
    }

    #[test]
    fn layout_variables_are_counted_from_zero() {
        let n = Names::default();
        let s = "let r#layout_info_9 = 1 ; f (layout_info_12 , r#layout_info_9 , layout_info_v)";
        assert_eq!(text(s, &n), "let r#layout_info_0 = 1 ;\nf (r#layout_info_1 , r#layout_info_0 , layout_info_v)\n");
    }

    #[test]
    fn numbers_become_names() {
        let n = Names {
            strings: vec!["_T_a".into(), "_T_b".into()],
            resources: [("SLINT_EMBEDDED_RESOURCE_1".to_owned(), "_R_x".to_owned())].into(),
        };
        let p = print("& self :: _SLINT_TRANSLATED_STRINGS\n [1usize] , SLINT_EMBEDDED_RESOURCE_1", &n).unwrap();
        assert_eq!(p.text, "& self :: _T_b , _R_x\n");
        assert_eq!(p.strings, [1].into());
        assert!(print("_SLINT_TRANSLATED_STRINGS [i]", &n).is_err());
        assert!(print("_SLINT_TRANSLATED_STRINGS [7usize]", &n).is_err());
    }
}
