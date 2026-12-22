//! A frozen, wallet-scoped cursor includes module-decorated incoming payments.
use crate::{bad_params, HostFail};
use serde_json::{json, Value};
use std::collections::VecDeque;

const COLUMNS: [&str; 5] = ["sends", "incoming", "found", "received_from", "past"];
const ROWS: usize = 64;

#[derive(Default)]
pub(super) struct Snapshots {
    recent: VecDeque<(String, Vec<Value>)>,
}

impl Snapshots {
    pub(super) fn open(&mut self, mut body: Value) -> Result<Value, HostFail> {
        let fields = body
            .as_object_mut()
            .ok_or_else(|| bad_params("invalid history"))?;
        let mut columns = Vec::new();
        for name in COLUMNS {
            let rows = match fields.remove(name) {
                Some(Value::Array(rows)) => rows,
                None if matches!(name, "received_from" | "past") => Vec::new(),
                _ => return Err(bad_params("invalid history column")),
            };
            columns.push((name, rows.into_iter()));
        }
        let id = hex::encode(crate::random::<16>()?.as_slice());
        let mut pages = Vec::new();
        loop {
            let mut page = fields.clone();
            for (name, rows) in &mut columns {
                let items = rows.by_ref().take(ROWS).collect();
                page.insert((*name).to_owned(), Value::Array(items));
            }
            let more = columns.iter().any(|(_, rows)| rows.len() != 0);
            let next = if more {
                json!(format!("{id}:{}", pages.len().saturating_add(1)))
            } else {
                Value::Null
            };
            page.insert("next_cursor".into(), next);
            let page = Value::Object(page);
            if page.to_string().len() > 512 * 1024 {
                return Err(bad_params("invalid history row size"));
            }
            pages.push(page);
            if !more {
                break;
            }
        }
        let first = pages
            .first_mut()
            .ok_or_else(|| bad_params("missing history page"))?
            .take();
        if pages.len() > 1 {
            // Two UI windows may read separate snapshots. An evicted cursor fails explicitly.
            if self.recent.len() >= 2 {
                self.recent.pop_front();
            }
            self.recent.push_back((id, pages));
        }
        Ok(first)
    }

    pub(super) fn page(&self, cursor: &str) -> Result<Value, HostFail> {
        let refused = || bad_params("history snapshot expired; read from the start");
        let (id, page) = cursor.split_once(':').ok_or_else(refused)?;
        let index = page
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(refused)?;
        self.recent
            .iter()
            .find(|(token, _)| id == token)
            .and_then(|(_, pages)| pages.get(index))
            .cloned()
            .ok_or_else(refused)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_history_keeps_its_rows_across_pages_and_windows() -> Result<(), String> {
        let rows = (0..2200)
            .map(|i| json!({"op":i,"detail":"x".repeat(600)}))
            .collect::<Vec<_>>();
        let body = json!({"sends":rows,"incoming":[],"found":[],"received_from":[{"from":"sender"}],"k_conf":10});
        assert!(body.to_string().len() > 1 << 20);
        let mut reader = Snapshots::default();
        let mut page = reader.open(body).map_err(|_| "open")?;
        let other = reader
            .open(json!({"sends":vec![json!(0);90], "incoming":[], "found":[]}))
            .map_err(|_| "other")?;
        assert!(other.get("next_cursor").is_some_and(Value::is_string));
        let mut count = 0;
        loop {
            assert!(page.to_string().len() < 1 << 20);
            for row in page.get("sends").and_then(Value::as_array).ok_or("sends")? {
                assert_eq!(row.get("op").and_then(Value::as_u64), Some(count));
                count += 1;
            }
            let Some(next) = page.get("next_cursor").and_then(Value::as_str) else {
                break;
            };
            assert!(Snapshots::default().page(next).is_err());
            let reread = reader.page(next).map_err(|_| "read")?;
            assert_eq!(reader.page(next).ok(), Some(reread.clone()));
            page = reread;
        }
        assert_eq!(count, 2200);
        Ok(())
    }
}
