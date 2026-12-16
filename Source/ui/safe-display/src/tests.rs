use super::*;
#[path = "../../../test-support/checked.rs"]
mod checked;
use checked::{Checked, TestFailure, TestResult};

// ---- О1: one line of someone else's text

#[test]
fn direction_and_invisible_characters_are_removed_and_said() {
    // "аннa" + right-to-left override + "exe.txt": seen as something else.
    let shown = foreign_line("Аня\u{202E}txt.exe", NAME_CHARS);
    assert_eq!(shown.text, "Аняtxt.exe");
    assert!(shown.changed);
    for c in ['\u{200B}', '\u{200D}', '\u{2066}', '\u{2069}', '\u{FEFF}', '\u{061C}', '\u{E0041}', '\u{00AD}', '\u{3164}'] {
        let shown = foreign_line(&format!("Па{c}вел"), NAME_CHARS);
        assert_eq!(shown.text, "Павел", "{:?}", c);
        assert!(shown.changed, "{:?}", c);
    }
}

#[test]
fn plain_text_is_not_marked_changed() {
    let shown = foreign_line("Кофейня «Утро», 2 этаж", NOTE_CHARS);
    assert_eq!(shown.text, "Кофейня «Утро», 2 этаж");
    assert!(!shown.changed && !shown.mixed_scripts && !shown.cut);
}

#[test]
fn a_line_has_no_line_breaks_or_controls() {
    let shown = foreign_line("  Счёт\nза\r\nкофе\tи\u{0007}чай  ", NOTE_CHARS);
    assert_eq!(shown.text, "Счёт за кофе и чай");
    assert!(shown.changed, "tab and bell are not plain spaces");
    let shown = foreign_line("одна\u{2028}строка", NOTE_CHARS);
    assert_eq!(shown.text, "одна строка");
    assert!(shown.changed);
    let shown = foreign_line("два\n\nабзаца", NOTE_CHARS);
    assert_eq!(shown.text, "два абзаца");
    assert!(!shown.changed, "a plain line break is not hidden text");
}

// ---- О2: several lines

#[test]
fn a_message_keeps_lines_but_not_more_than_two_breaks() {
    let shown = foreign_text("привет\n\n\n\n\nкак дела?\n", MESSAGE_CHARS);
    assert_eq!(shown.text, "привет\n\nкак дела?");
    let shown = foreign_text("\n\n  первая  \n вторая", MESSAGE_CHARS);
    assert_eq!(shown.text, "первая\nвторая");
    let shown = foreign_text("строка\r\nещё", MESSAGE_CHARS);
    assert_eq!(shown.text, "строка\nещё");
    assert!(!shown.changed);
}

// ---- О3: combining marks

#[test]
fn piles_of_combining_marks_are_cut_to_two() {
    let zalgo = "а\u{0301}\u{0302}\u{0303}\u{0304}б";
    let shown = foreign_line(zalgo, NAME_CHARS);
    assert_eq!(shown.text, "а\u{0301}\u{0302}б");
    assert!(shown.changed);
    let ok = foreign_line("е\u{0308}лка", NAME_CHARS);
    assert_eq!(ok.text, "е\u{0308}лка");
    assert!(!ok.changed);
    let lone = foreign_line("\u{0301}имя", NAME_CHARS);
    assert_eq!(lone.text, "имя");
    assert!(lone.changed);
}

// ---- О4: mixed scripts

#[test]
fn a_word_of_latin_and_cyrillic_letters_is_marked() {
    // Latin "a" and "o" inside a Cyrillic name.
    assert!(foreign_line("Пaвел", NAME_CHARS).mixed_scripts);
    assert!(foreign_line("Kофейня", NAME_CHARS).mixed_scripts);
    assert!(foreign_line("Ρavel", NAME_CHARS).mixed_scripts, "Greek capital rho");
    assert!(foreign_line("ｐavel", NAME_CHARS).mixed_scripts, "full width p");
    assert!(!foreign_line("Павел Pavel", NAME_CHARS).mixed_scripts, "two words, each in one script");
    assert!(!foreign_line("Grin Coffee 24", NAME_CHARS).mixed_scripts);
}

// ---- О5: length

#[test]
fn long_text_is_cut_on_a_character_with_an_ellipsis() {
    let long = "щ".repeat(40);
    let shown = foreign_line(&long, NAME_CHARS);
    assert_eq!(shown.text.chars().count(), NAME_CHARS);
    assert!(shown.text.ends_with('…'));
    assert!(shown.cut);
    let exact = "щ".repeat(NAME_CHARS);
    let shown = foreign_line(&exact, NAME_CHARS);
    assert_eq!(shown.text, exact);
    assert!(!shown.cut);
    // A combining mark is never left on the ellipsis.
    let marks = format!("{}е\u{0301}хвост", "ы".repeat(NAME_CHARS - 3));
    let shown = foreign_line(&marks, NAME_CHARS);
    assert!(!shown.text.contains("\u{0301}…"), "{:?}", shown.text);
    assert!(shown.cut);
}

// ---- О6: amounts

#[test]
fn amounts_are_exact_and_formatted_one_way() {
    assert_eq!(amount(0), "0.00");
    assert_eq!(amount(1), "0.000000001");
    assert_eq!(amount(23_000_000), "0.023");
    assert_eq!(amount(500_000_000), "0.50");
    assert_eq!(amount(24_137_000_000), "24.137");
    assert_eq!(amount(9_999_990_000_000), "9999.99");
    assert_eq!(amount(10_000 * NANO), "10\u{202F}000.00");
    assert_eq!(amount(1_234_567 * NANO + 1), "1\u{202F}234\u{202F}567.000000001");
    assert_eq!(amount(u64::MAX), "18\u{202F}446\u{202F}744\u{202F}073.709551615");
}

// ---- О7: addresses

fn encode(hrp: &str, data: &[u8]) -> TestResult<String> {
    let expanded: Vec<u8> = hrp.bytes().map(|b| b >> 5).chain([0]).chain(hrp.bytes().map(|b| b & 31)).collect();
    let pm = polymod(expanded.iter().copied().chain(data.iter().copied()).chain([0; 6])) ^ 1;
    let mut out = format!("{hrp}1");
    let checksum = [25, 20, 15, 10, 5, 0].map(|shift| (pm >> shift) & 31);
    for v in data.iter().copied().map(u32::from).chain(checksum) {
        let index = usize::try_from(v).checked()?;
        out.push(char::from(*CHARSET.get(index).checked()?));
    }
    Ok(out)
}

fn sample_address(seed: u8) -> TestResult<String> {
    let data: Vec<u8> = (0..52u8).map(|i| (i.wrapping_mul(7).wrapping_add(seed)) % 32).collect();
    encode(ADDRESS_PREFIX, &data)
}

#[test]
fn the_check_sum_is_bech32() -> TestResult {
    // Vectors from BIP 173.
    let vector = |s: &str| -> TestResult<bool> {
        let (hrp, data) = s.rsplit_once('1').checked()?;
        let values = data.bytes().map(|b| {
            let index = CHARSET.iter().position(|c| *c == b).checked()?;
            u8::try_from(index).checked()
        }).collect::<TestResult<Vec<_>>>()?;
        Ok(checksum_ok(hrp, &values))
    };
    assert!(vector("a12uel5l")?);
    assert!(vector("abcdef1qpzry9x8gf2tvdw0s3jn54khce6mua7lmqqqxw")?);
    assert!(vector("split1checkupstagehandshakeupstreamerranterredcaperred2y9e3w")?);
    assert!(!vector("a12uel5m")?);
    Ok(())
}

#[test]
fn a_good_address_is_split_into_groups() -> TestResult {
    let text = sample_address(3)?;
    let a = address(&text).checked()?;
    assert_eq!(a.full, text);
    assert_eq!(a.groups.first().map(String::as_str), Some("grin1"));
    assert!(a.groups.iter().skip(1).rev().skip(1).all(|g| g.len() == 4));
    assert_eq!(a.groups.concat(), text);
    assert_eq!(address(&text.to_ascii_uppercase()).checked()?.full, text, "all upper case is the same address");
    Ok(())
}

#[test]
fn a_wrong_address_is_refused() -> TestResult {
    let text = sample_address(5)?;
    // One character changed.
    let mut chars: Vec<char> = text.chars().collect();
    let character = chars.get_mut(20).checked()?;
    *character = if *character == 'q' { 'p' } else { 'q' };
    let typo: String = chars.into_iter().collect();
    assert_eq!(address(&typo), Err(AddressError::Checksum));
    // Two neighbours swapped.
    let mut chars: Vec<char> = text.chars().collect();
    let j = chars.windows(2).enumerate().skip(6).find_map(|(j, pair)| {
        let [first, second] = pair else { return None };
        (first != second).then_some(j)
    }).checked()?;
    chars.swap(j, j.checked_add(1).checked()?);
    assert_eq!(address(&chars.into_iter().collect::<String>()), Err(AddressError::Checksum));
    // Mixed case, foreign letters, other prefix, length.
    let k = text.char_indices().skip(5).find(|(_, c)| c.is_ascii_lowercase()).checked()?.0;
    let mut mixed = text.clone();
    let range = k..k.checked_add(1).checked()?;
    mixed.replace_range(range.clone(), &text.get(range).checked()?.to_ascii_uppercase());
    assert_ne!(mixed, text);
    assert_eq!(address(&mixed), Err(AddressError::Characters));
    assert_eq!(address(&text.replacen('q', "о", 1)), Err(AddressError::Characters), "Cyrillic о");
    assert_eq!(address(&text.replacen('q', "b", 1)), Err(AddressError::Characters), "b is not in the set");
    assert_eq!(address(&encode("xgrin", &[1; 52])?), Err(AddressError::Prefix));
    assert_eq!(address(&encode("grin", &[1; 20])?), Err(AddressError::Length));
    assert_eq!(address(&format!("{text}{}", "q".repeat(40))), Err(AddressError::Length));
    Ok(())
}

// ---- О8: recipient

#[test]
fn a_contact_is_named_only_for_the_very_same_address() -> TestResult {
    let anya = sample_address(7)?;
    let other = sample_address(8)?;
    let to = address(&anya).checked()?;
    let contacts = [("Павел", other.as_str()), ("Аня", anya.as_str())];
    match recipient(&to, contacts) {
        Recipient::Contact(name) => assert_eq!(name.text, "Аня"),
        Recipient::Unknown => return Err(TestFailure::new("Аня is a contact")),
    }
    let stranger = address(&sample_address(9)?).checked()?;
    assert_eq!(recipient(&stranger, contacts), Recipient::Unknown);
    // A stored address that does not pass the check names nobody.
    assert_eq!(recipient(&to, [("Аня", "grin1broken")]), Recipient::Unknown);
    // The contact's name is someone else's text too.
    let tricky = [("Аня\u{202E}", anya.as_str())];
    match recipient(&to, tricky) {
        Recipient::Contact(name) => assert!(name.changed && name.text == "Аня"),
        Recipient::Unknown => return Err(TestFailure::new("still the same address")),
    }
    Ok(())
}

#[test]
fn a_key_becomes_its_slatepack_address() -> TestResult {
    // Reference values from an independent encoder (BIP 173 bit grouping).
    let mut key = [0u8; 32];
    for (i, b) in key.iter_mut().enumerate() {
        *b = u8::try_from(i).checked()?;
    }
    let main = address_of_key(&key, false);
    assert_eq!(main, "grin1qqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0s90zndu");
    let test = address_of_key(&[255; 32], true);
    assert_eq!(test, "tgrin1llllllllllllllllllllllllllllllllllllllllllllllllllls3s80rl");
    let a = address(&main).checked()?;
    assert!(!a.testnet && a.groups.first().map(String::as_str) == Some("grin1"));
    let t = address(&test).checked()?;
    assert!(t.testnet && t.groups.first().map(String::as_str) == Some("tgrin1"));
    Ok(())
}

// ---- О11: the key inside an address

#[test]
fn an_address_gives_back_its_key() -> TestResult {
    for (seed, testnet) in [(0u8, false), (7, true), (0xff, false), (0x5a, true)] {
        let mut key = [0; 32];
        for (byte, index) in key.iter_mut().zip(0u8..) {
            *byte = seed.wrapping_mul(31).wrapping_add(index.wrapping_mul(13));
        }
        let text = address_of_key(&key, testnet);
        let checked = address(&text).checked()?;
        assert_eq!(key_of_address(&checked), Some(key));
    }
    // a Mainnet key read from the Testnet form is the same key, the network differs
    let key = [9u8; 32];
    assert_eq!(key_of_address(&address(&address_of_key(&key, true)).checked()?), Some(key));
    Ok(())
}

#[test]
fn an_address_that_holds_something_else_gives_no_key() -> TestResult {
    // 53 groups: a clean 32-byte key and one group more
    let mut extra = [0u8; 53];
    *extra.last_mut().checked()? = 3;
    let long = encode("grin", &extra)?;
    assert_eq!(key_of_address(&address(&long).checked()?), None);
    // 51 groups: fewer
    let short = encode("grin", &[1u8; 51])?;
    assert_eq!(key_of_address(&address(&short).checked()?), None);
    // 52 groups, but the four spare bits are not zero
    let mut values = [0u8; 52];
    *values.last_mut().checked()? = 1;
    let padded = encode("grin", &values)?;
    assert_eq!(key_of_address(&address(&padded).checked()?), None);
    *values.last_mut().checked()? = 16;
    let fine = encode("grin", &values)?;
    assert!(key_of_address(&address(&fine).checked()?).is_some());
    Ok(())
}

// ---- О12: an amount typed by a person

#[test]
fn typed_amounts_are_read_exactly() {
    assert_eq!(parse_amount("1.5"), Ok(1_500_000_000));
    assert_eq!(parse_amount("1,5"), Ok(1_500_000_000));
    assert_eq!(parse_amount(" 2 "), Ok(2 * NANO));
    assert_eq!(parse_amount(".5"), Ok(500_000_000));
    assert_eq!(parse_amount("5."), Ok(5 * NANO));
    assert_eq!(parse_amount("0.000000001"), Ok(1));
    assert_eq!(parse_amount("1 000"), Ok(1000 * NANO));
    assert_eq!(parse_amount("12\u{202F}345,6"), Ok(12_345_600_000_000));
    assert_eq!(parse_amount("18446744073.709551615"), Ok(u64::MAX));
    // what the screen shows can be typed back
    assert_eq!(parse_amount(&amount(24_137_000_000)), Ok(24_137_000_000));
}

#[test]
fn typed_amounts_are_refused_rather_than_guessed() {
    assert_eq!(parse_amount(""), Err(AmountError::Empty));
    assert_eq!(parse_amount("   "), Err(AmountError::Empty));
    assert_eq!(parse_amount("0.0000000001"), Err(AmountError::TooPrecise));
    assert_eq!(parse_amount("1.0000000005"), Err(AmountError::TooPrecise));
    assert_eq!(parse_amount("18446744073.709551616"), Err(AmountError::TooLarge));
    assert_eq!(parse_amount("99999999999999999999"), Err(AmountError::TooLarge));
    assert_eq!(parse_amount("0"), Err(AmountError::Zero));
    assert_eq!(parse_amount("0,000"), Err(AmountError::Zero));
    for bad in ["1.2.3", "1,2.3", "-1", "+1", "1e3", ".", ",", "１", "1 . 5x", "0x10", "1_000"] {
        assert_eq!(parse_amount(bad), Err(AmountError::Characters), "{bad}");
    }
}

// ---- О3: the limit holds for every combining mark, whatever its script

#[test]
fn no_script_keeps_a_pile_of_combining_marks() {
    let piles: [(&str, char, char, usize); 22] = [
        ("combining diacriticals", 'a', '\u{0300}', 2),
        ("cyrillic titlo", 'а', '\u{0483}', 2),
        ("cyrillic enclosing", 'а', '\u{0488}', 2),
        ("hebrew accent", 'א', '\u{0591}', 4),
        ("arabic fathatan", 'ب', '\u{064B}', 4),
        ("arabic small high", 'ب', '\u{06D6}', 4),
        ("syriac vowel", 'ܐ', '\u{0730}', 4),
        ("devanagari anusvara", 'क', '\u{0902}', 4),
        ("devanagari vowel sign (spacing)", 'क', '\u{093E}', 4),
        ("bengali vowel sign", 'ক', '\u{09BE}', 4),
        ("tamil vowel sign", 'க', '\u{0BBE}', 4),
        ("thai mai han-akat", 'ก', '\u{0E31}', 2),
        ("thai maitaikhu", 'ก', '\u{0E47}', 2),
        ("thai mai tho on latin", 'a', '\u{0E49}', 2),
        ("lao tone", 'ກ', '\u{0EC8}', 4),
        ("tibetan vowel", 'ཀ', '\u{0F72}', 4),
        ("myanmar vowel", 'က', '\u{102D}', 6),
        ("khmer vowel", 'ក', '\u{17B7}', 4),
        ("extended", 'a', '\u{1AB0}', 2),
        ("for symbols", 'a', '\u{20D0}', 2),
        ("kana voiced mark", 'か', '\u{3099}', 2),
        ("musical stem", 'a', '\u{1D165}', 2),
    ];
    for (name, base, mark, most) in piles {
        let mut input = String::from(base);
        for _ in 0..50 {
            input.push(mark);
        }
        input.push('b');
        for shown in [foreign_line(&input, NAME_CHARS), foreign_text(&input, MESSAGE_CHARS)] {
            let left = shown.text.chars().filter(|c| *c == mark).count();
            assert!(left <= most, "{name}: {left} marks left, at most {most} allowed");
            assert!(left >= 1, "{name}: one mark is ordinary text");
            assert!(shown.changed, "{name}: the reader is told");
            assert!(!shown.cut, "{name}: nothing but the pile was taken");
        }
    }
    // a whole message of one letter and marks
    let mut tower = String::from("ก");
    for _ in 0..1999 {
        tower.push('\u{0E49}');
    }
    let shown = foreign_text(&tower, MESSAGE_CHARS);
    assert_eq!(shown.text, "ก\u{0E49}\u{0E49}");
    assert!(shown.changed);
    // marks of several scripts on one letter do not add their limits up
    let mut mixed = String::from("a");
    for mark in ['\u{0300}', '\u{0591}', '\u{064B}', '\u{0902}', '\u{0E49}', '\u{0F72}', '\u{102D}', '\u{17B7}'] {
        for _ in 0..6 {
            mixed.push(mark);
        }
    }
    let shown = foreign_line(&mixed, NOTE_CHARS);
    assert!(shown.text.chars().count() <= 7, "{:?}", shown.text);
    assert!(shown.changed);
}

#[test]
fn ordinary_words_with_marks_are_not_touched() {
    let words = [
        // Thai: «water», «at», «right», «visitor», «pump»
        "น้ำ",
        "ที่",
        "สิทธิ์",
        "ผู้เยี่ยม",
        "ปั๊ม",
        // Thai «water» spelled with the two parts of sara am apart
        "น\u{0E4D}\u{0E49}\u{0E32}",
        // Lao: «to play»
        "ຫຼິ້ນ",
        // Hindi: «Hindi», «to the horses», «life», «thank you»
        "हिन्दी",
        "घोड़ों",
        "ज़िंदगी",
        "धन्यवाद",
        // Bengali, Tamil, Kannada (its long o with anusvara taken apart), Sinhala
        "বাংলা",
        "কড়ি",
        "தமிழ்",
        "ಕ\u{0CC6}\u{0CC2}\u{0CD5}\u{0C82}",
        "සිංහල",
        // Vietnamese, composed and taken apart
        "Việt Nam",
        "Vie\u{0323}\u{0302}t",
        "người",
        // Arabic with its vowels; the name of God as the Qur'an spells it
        "مُحَمَّدٌ",
        "ٱللَّٰهِ",
        "السَّلَامُ عَلَيْكُمْ",
        // Hebrew with points; the first word of Genesis with its accent
        "שָּׁלוֹם",
        "בְּרֵאשִׁ֖ית",
        // Burmese: «secret», «town»; Tibetan: «accomplished»; Khmer: «I»
        "လျှို့ဝှက်",
        "မြို့",
        "བསྒྲུབས",
        "ខ្ញុំ",
        // Russian with a stress mark, Japanese with a combining voiced mark, Korean
        "за\u{0301}мок",
        "か\u{3099}",
        "한국어",
    ];
    for word in words {
        for shown in [foreign_line(word, NAME_CHARS), foreign_text(word, MESSAGE_CHARS)] {
            assert_eq!(shown.text, word, "{word}");
            assert!(!shown.changed && !shown.cut && !shown.mixed_scripts, "{word}: {shown:?}");
        }
    }
}

// ---- О1: characters that draw nothing or attach to their neighbours

#[test]
fn hidden_characters_named_by_the_audit_are_removed_and_said() {
    let hidden = ['\u{FFFC}', '\u{1D159}', '\u{06DD}', '\u{08E2}', '\u{110BD}']
        .into_iter()
        .chain('\u{FE00}'..='\u{FE0F}')
        .chain(['\u{E0100}', '\u{E0101}', '\u{E01EF}'])
        .chain('\u{0600}'..='\u{0605}')
        .chain('\u{13430}'..='\u{1343F}')
        .chain('\u{1BCA0}'..='\u{1BCA3}');
    for c in hidden {
        for shown in [foreign_line(&format!("ab{c}cd"), NAME_CHARS), foreign_text(&format!("ab{c}cd"), MESSAGE_CHARS)] {
            assert_eq!(shown.text, "abcd", "U+{:04X}", u32::from(c));
            assert!(shown.changed, "U+{:04X}", u32::from(c));
        }
    }
    // a blank braille cell looks like a space and is shown as one
    let shown = foreign_line("ab\u{2800}cd\u{2800}", NAME_CHARS);
    assert_eq!(shown.text, "ab cd");
    assert!(shown.changed);
    // two names that differ only by such a character are told apart by the mark
    let plain = foreign_line("Anna", NAME_CHARS);
    let twin = foreign_line("An\u{FE0F}na", NAME_CHARS);
    assert_eq!(plain.text, twin.text);
    assert!(!plain.changed && twin.changed);
}

#[test]
fn the_emoji_selector_stays_only_on_an_emoji() {
    for emoji in ["❤\u{FE0F}", "☺\u{FE0F}", "✔\u{FE0F} ok", "🏳\u{FE0F}", "1\u{FE0F}\u{20E3}", "#\u{FE0F}\u{20E3} 5", "👍", "🙂 привет"] {
        for shown in [foreign_line(emoji, NAME_CHARS), foreign_text(emoji, MESSAGE_CHARS)] {
            assert_eq!(shown.text, emoji, "{emoji}");
            assert!(!shown.changed, "{emoji}");
        }
    }
    for (input, text) in [
        ("❤\u{FE0F}\u{FE0F}\u{FE0F}", "❤\u{FE0F}"),
        ("a\u{FE0F}", "a"),
        ("1\u{FE0F}", "1"),
        ("1\u{FE0F}2", "12"),
        ("❤ \u{FE0F}", "❤"),
        ("❤\n\u{FE0F}x", "❤ x"),
        ("\u{FE0F}❤", "❤"),
        ("❤\u{FE0E}", "❤"),
        ("葛\u{E0100}", "葛"),
    ] {
        let shown = foreign_line(input, NAME_CHARS);
        assert_eq!(shown.text, text, "{input:?}");
        assert!(shown.changed, "{input:?}");
    }
}

// Task 0.5.4A, item 18: one list of characters that are never drawn. The
// table is what the other filters of the program are held to in their own
// tests; here it is held equal to `invisible` over every code point.
#[test]
fn the_table_of_invisible_characters_is_the_list_of_this_filter() {
    const TABLE: &[(u32, u32)] = include!("invisible_table.rs");
    let listed = |code: u32| TABLE.iter().any(|&(first, last)| (first..=last).contains(&code));
    for c in (0..=0x10FFFF_u32).filter_map(char::from_u32) {
        assert_eq!(invisible(c), listed(u32::from(c)), "U+{:04X}", u32::from(c));
    }
    // the two line separators are line breaks: a space in a line, never a gap
    for c in ['\u{2028}', '\u{2029}'] {
        assert_eq!(foreign_line(&format!("a{c}b"), NAME_CHARS).text, "a b", "U+{:04X}", u32::from(c));
    }
}
