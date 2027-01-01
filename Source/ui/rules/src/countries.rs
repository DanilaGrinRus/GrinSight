//! The names of the countries and a place for each on the schematic drawing.
//! Made by `tools-geo/build.py`; names from Unicode CLDR, outlines by hand.

static TABLE: &str = include_str!("../data/countries.txt");

/// Languages in the order of the columns.
const LANGUAGES: [&str; 9] = ["en", "ru", "de", "es", "fr", "ja", "ko", "tr", "zh"];

/// The drawing: its width, its height and the land as the commands of a path.
pub fn land() -> (f32, f32, &'static str) {
    let mut parts = TABLE.lines().next().unwrap_or_default().splitn(3, '|');
    let mut size = || parts.next().and_then(|n| n.parse().ok()).unwrap_or(1.);
    let (width, height) = (size(), size());
    (width, height, parts.next().unwrap_or_default())
}

/// The place and the name of a country, by its two letters.
pub fn country(code: &str, language: &str) -> Option<(f32, f32, &'static str)> {
    let mut row = TABLE.lines().skip(1).find(|line| line.split('|').next() == Some(code))?.split('|').skip(1);
    let (x, y) = (row.next()?.parse().ok()?, row.next()?.parse().ok()?);
    let column = LANGUAGES.iter().position(|l| *l == language).unwrap_or(0);
    Some((x, y, row.nth(column)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_country_has_a_name_and_a_place_on_the_drawing() {
        let (width, height, land) = land();
        assert!(width > 300. && height > 100. && land.starts_with('M') && land.len() > 1000);
        assert_eq!(country("DE", "ru").map(|c| c.2), Some("Германия"));
        assert_eq!(country("DE", "xx").map(|c| c.2), Some("Germany"));
        assert!(country("ZZ", "en").is_none() && country("", "en").is_none());
        for line in TABLE.lines().skip(1) {
            let code = line.split('|').next().unwrap_or_default();
            for language in LANGUAGES {
                let found = country(code, language);
                // Antarctica is below the edge of the drawing
                assert!(found.is_some_and(|(x, y, name)| !name.is_empty() && (0. ..=width).contains(&x) && (code == "AQ" || (0. ..=height).contains(&y))), "{line}");
            }
        }
    }
}
