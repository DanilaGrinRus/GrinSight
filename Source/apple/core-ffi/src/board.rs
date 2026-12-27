//! The pictures of listings: names out of a fixed set, drawn from 20 rows of 20
//! dots. A listing supplies a name and never a file or an address.

use crate::calls::{text, Answer};
use serde_json::{json, Value};
use std::sync::LazyLock;

static ICONS: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../../../paycore/board-pipe/board-icons.json")).unwrap_or_default());

fn icons() -> impl Iterator<Item = (&'static str, &'static Value)> {
    ICONS.get("icons").and_then(Value::as_array).into_iter().flatten().filter_map(|icon| Some((icon.get("name")?.as_str()?, icon.get("rows")?)))
}

pub(crate) fn answer(name: &str, args: &Value) -> Answer {
    match name {
        "icons" => Ok(json!(icons().map(|(name, _)| name).collect::<Vec<_>>())),
        // the runs of dots of one picture: row, first column, length; "other" for a name this version does not know
        "icon" => {
            let wanted = text(args, "name")?;
            let rows = icons().find(|(name, _)| *name == wanted).or_else(|| icons().find(|(name, _)| *name == "other")).ok_or("no_icon")?.1;
            let mut runs = Vec::new();
            for (y, row) in rows.as_array().into_iter().flatten().filter_map(Value::as_str).enumerate().take(20) {
                let mut start = None;
                for (x, dot) in row.bytes().chain([b'.']).enumerate() {
                    match (dot == b'#', start) {
                        (true, None) => start = Some(x),
                        (false, Some(from)) => { runs.push(json!([y, from, x.saturating_sub(from)])); start = None; }
                        _ => {}
                    }
                }
            }
            Ok(Value::Array(runs))
        }
        _ => Err("unknown_call"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::ask;

    #[test]
    fn every_picture_is_drawn_and_an_unknown_name_is_other() -> Result<(), Box<dyn std::error::Error>> {
        let names = ask("board.icons", json!({}))?;
        assert_eq!(names.as_array().map(Vec::len), Some(40));
        for name in names.as_array().into_iter().flatten() {
            let runs = ask("board.icon", json!({ "name": name }))?;
            assert!(runs.as_array().is_some_and(|runs| !runs.is_empty() && runs.iter().all(|run| run[1].as_u64().zip(run[2].as_u64()).is_some_and(|(x, n)| n > 0 && x + n <= 20))), "{name}");
        }
        assert_eq!(ask("board.icon", json!({ "name": "https://a.example" })), ask("board.icon", json!({ "name": "other" })));
        Ok(())
    }
}
