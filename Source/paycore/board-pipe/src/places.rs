//! Canonical listing place spellings shared by the composer and the transport.

pub fn has_wallet_reference(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "grin1",
        "npub1",
        "glaux2:",
        "glaux3:",
        "glaux4:",
        "grinsight:contact?",
        "nsec1",
    ]
    .iter()
    .any(|candidate| text.contains(candidate))
}

pub fn valid_listing_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.chars().count() <= 32
        && tag
            .chars()
            .all(|c| c == '-' || c == '_' || c.is_numeric() || c.is_lowercase())
        && !has_wallet_reference(tag)
}

pub fn location_tag(location: &str) -> Option<String> {
    let lower = location.trim().to_lowercase();
    let slug = match lower.as_str() {
        "россия" | "russia" | "russland" | "russie" | "ロシア" | "러시아" | "俄罗斯" => {
            "russia"
        }
        "таиланд" | "thailand" | "thaïlande" | "タイ" | "태국" | "泰国" => "thailand",
        "германия" | "germany" | "deutschland" | "allemagne" | "ドイツ" | "독일" | "德国" => {
            "germany"
        }
        "франция" | "france" | "frankreich" | "フランス" | "프랑스" | "法国" => {
            "france"
        }
        "япония" | "japan" | "japon" | "日本" | "일본" => "japan",
        "китай" | "china" | "chine" | "中国" | "중국" => "china",
        "москва" | "moscow" | "moskau" | "moscou" | "モスクワ" | "모스크바" | "莫斯科" => {
            "moscow"
        }
        "париж" | "paris" | "パリ" | "파리" | "巴黎" => "paris",
        "берлин" | "berlin" | "ベルリン" | "베를린" | "柏林" => "berlin",
        "бангкок" | "bangkok" | "バンコク" | "방콕" | "曼谷" | "กรุงเทพ" | "กรุงเทพฯ" => {
            "bangkok"
        }
        "токио" | "tokyo" | "tokio" | "東京" | "도쿄" | "东京" => "tokyo",
        _ if valid_listing_tag(&lower) => &lower,
        _ => return None,
    };
    Some(slug.to_owned())
}

#[cfg(test)]
mod tests {
    use super::location_tag;

    #[test]
    fn aliases_and_free_tags_use_the_same_rule_in_ui_and_transport() {
        for spelling in ["Бангкок", "Bangkok", "กรุงเทพ"] {
            assert_eq!(location_tag(spelling).as_deref(), Some("bangkok"));
        }
        assert_eq!(location_tag(" My-Place ").as_deref(), Some("my-place"));
        assert_eq!(location_tag("two words"), None);
        assert_eq!(location_tag("grin1abc"), None);
    }
}
