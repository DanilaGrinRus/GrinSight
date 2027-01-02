//! Names as a person reads them: what is drawn, and which two look the same.
//! The wallet process and its window compare by this one rule.
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// Characters that are never drawn: they change direction, hide, join, tag
/// or break text, so what is seen is not what is there. The one list for
/// every text filter of the host; not weaker than `fly-safe-display`.
pub fn never_drawn(c: char) -> bool {
    matches!(c,
        '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
        | '\u{fff9}'..='\u{fffb}'
        | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0000}'..='\u{e007f}')
}

/// The window shows this much of any contact name; what follows can be cut off.
pub const NAME_SHOWN: usize = 31;

/// A letter or digit as the Latin one it is easily taken for. Both cases of a
/// letter fold together, so the pairs follow whichever case looks alike.
fn look_alike(c: char) -> char {
    match c {
        '\u{0430}' | '\u{03b1}' => 'a',
        '\u{0432}' | '\u{03b2}' => 'b',
        '\u{0441}' => 'c',
        '\u{0501}' => 'd',
        '\u{0435}' | '\u{0451}' | '\u{03b5}' => 'e',
        '\u{043d}' | '\u{04bb}' | '\u{03b7}' => 'h',
        '1' | 'l' | '\u{0456}' | '\u{04cf}' | '\u{03b9}' => 'i',
        '\u{0458}' => 'j',
        '\u{043a}' | '\u{03ba}' => 'k',
        '\u{043c}' | '\u{03bc}' => 'm',
        '\u{03bd}' => 'n',
        '0' | '\u{043e}' | '\u{03bf}' => 'o',
        '\u{0440}' | '\u{03c1}' => 'p',
        '\u{0455}' => 's',
        '\u{0442}' | '\u{03c4}' => 't',
        '\u{0445}' | '\u{03c7}' => 'x',
        '\u{0443}' | '\u{03c5}' => 'y',
        '\u{03b6}' => 'z',
        c => c,
    }
}

/// What the window never draws, from its own list: a name that differs from
/// another only by such a character is the same name on the screen.
const UNDRAWN: &[(u32, u32)] = include!("../../../ui/safe-display/src/invisible_table.rs");

fn drawn(c: char) -> bool {
    let code = u32::from(c);
    !never_drawn(c) && !UNDRAWN.iter().any(|&(first, last)| (first..=last).contains(&code))
}

/// A name as a person reads it in the list: only the part shown, without
/// case, spaces, accents, simple punctuation and the difference of look-alike
/// letters. For comparing only, never for display.
pub fn name_as_read(name: &str) -> String {
    // the blank braille cell is drawn as a space; accents are no difference to rely on
    let plain: String = name
        .chars()
        .filter(|&c| drawn(c) && !is_combining_mark(c))
        .map(|c| if c == '\u{2800}' { ' ' } else { c })
        .collect();
    let line = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let shown: String = line.chars().take(NAME_SHOWN).collect();
    let shown: String = shown.nfkd().filter(|&c| drawn(c) && !is_combining_mark(c)).collect::<String>().to_lowercase();
    let read: String = shown
        .chars()
        .filter(|&c| !c.is_whitespace() && !c.is_ascii_punctuation() && c != '\u{b7}')
        .map(look_alike)
        .collect();
    if read.is_empty() { shown } else { read }
}

#[test]
fn names_that_look_the_same_read_the_same() {
    for other in ["danilabear", "D\u{0430}nil\u{0430}Be\u{0430}r", "Danila Bear", "Danila\u{200b}Bear", "Dan\u{ed}laBear", "Dani1aBear"] {
        assert_eq!(name_as_read(other), name_as_read("DanilaBear"), "{other:?}");
    }
    assert_ne!(name_as_read("DanilaBears"), name_as_read("DanilaBear"));
}
