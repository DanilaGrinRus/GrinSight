//! A table saved as a file: every cell of every file is written here.

/// A cell: quoted, and never taken for a formula by a table.
pub fn cell(text: &str) -> String {
    let guard = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) { "'" } else { "" };
    format!("\"{guard}{}\"", text.replace('"', "\"\""))
}

/// A sum for a table: the thin space between thousands would make it text.
pub fn plain(shown: &str) -> String { shown.replace('\u{202f}', "") }

/// The text of the file: the headings, then the rows. The mark at the start
/// tells a table that the text is UTF-8.
pub fn csv<R>(rows: impl Iterator<Item = R>) -> String
where
    R: IntoIterator,
    R::Item: AsRef<str>,
{
    let mut out = String::from("\u{feff}");
    for row in rows {
        out.push_str(&row.into_iter().map(|text| cell(text.as_ref())).collect::<Vec<_>>().join(";"));
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_is_neither_a_formula_nor_two_cells() {
        assert_eq!(csv([["a;b", "=1+1"], ["say \"hi\"", "-5"]].into_iter()), "\u{feff}\"a;b\";\"'=1+1\"\r\n\"say \"\"hi\"\"\";\"'-5\"\r\n");
        assert_eq!(plain("1\u{202f}000.50"), "1000.50");
    }
}
