use fly_paycore_chain_port::{
    kernel::{Action, Cursor, Leaf, LEAVES_PER_SEGMENT},
    Tip,
};
use fly_paycore_pipe_link::Cut;

pub(super) use fly_paycore_chain_port::kernel::{Answer, Query};

fn put_tip(bytes: &mut Vec<u8>, tip: Tip) {
    bytes.extend_from_slice(&tip.height.to_le_bytes());
    bytes.extend_from_slice(&tip.hash);
}

fn read_tip(cut: &mut Cut<'_>) -> Option<Tip> {
    Some(Tip {
        height: cut.u64()?,
        hash: cut.array()?,
    })
}

fn put_cursor(bytes: &mut Vec<u8>, cursor: Cursor) {
    put_tip(bytes, cursor.archive);
    bytes.extend_from_slice(&cursor.index.to_le_bytes());
}

fn read_cursor(cut: &mut Cut<'_>) -> Option<Cursor> {
    Some(Cursor {
        archive: read_tip(cut)?,
        index: cut.u64()?,
    })
}

pub(super) fn encode_query(query: Query) -> Vec<u8> {
    let mut bytes = Vec::new();
    put_tip(&mut bytes, query.at);
    bytes.extend_from_slice(&query.made.to_le_bytes());
    match query.action {
        Action::Read {
            cursor,
            allowed_bytes,
        } => {
            bytes.push(u8::from(cursor.is_some()));
            if let Some(cursor) = cursor {
                put_cursor(&mut bytes, cursor);
            }
            bytes.extend_from_slice(&allowed_bytes.to_le_bytes());
        }
        Action::Locate { cursor, pos } => {
            bytes.push(2);
            put_cursor(&mut bytes, cursor);
            bytes.extend_from_slice(&pos.to_le_bytes());
        }
    }
    bytes
}

pub(super) fn decode_query(bytes: &[u8]) -> Option<Query> {
    let mut cut = Cut(bytes);
    let at = read_tip(&mut cut)?;
    let made = cut.u64()?;
    let action = match cut.u8()? {
        0 => Action::Read {
            cursor: None,
            allowed_bytes: cut.u64()?,
        },
        1 => Action::Read {
            cursor: Some(read_cursor(&mut cut)?),
            allowed_bytes: cut.u64()?,
        },
        2 => Action::Locate {
            cursor: read_cursor(&mut cut)?,
            pos: cut.u64()?,
        },
        _ => return None,
    };
    cut.done().then_some(Query { at, made, action })
}

pub(super) fn encode_answer(answer: &Answer) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    match answer {
        Answer::NoRange => bytes.push(0),
        Answer::Restart => bytes.push(1),
        Answer::Pending => bytes.push(2),
        Answer::Consent(n) => {
            bytes.push(3);
            bytes.extend_from_slice(&n.to_le_bytes());
        }
        Answer::Piece {
            cursor,
            leaves,
            more,
        } => {
            if leaves.len() > LEAVES_PER_SEGMENT {
                return None;
            }
            bytes.push(4);
            put_cursor(&mut bytes, *cursor);
            bytes.push(u8::from(*more));
            bytes.extend_from_slice(&u16::try_from(leaves.len()).ok()?.to_le_bytes());
            for leaf in leaves {
                bytes.extend_from_slice(&leaf.pos.to_le_bytes());
                bytes.extend_from_slice(&leaf.excess);
            }
        }
        Answer::Located { height, exact } => {
            bytes.push(5);
            bytes.extend_from_slice(&height.to_le_bytes());
            bytes.push(u8::from(*exact));
        }
    }
    Some(bytes)
}

fn read_flag(cut: &mut Cut<'_>) -> Option<bool> {
    match cut.u8()? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

pub(super) fn decode_answer(query: Query, bytes: &[u8]) -> Option<Answer> {
    let mut cut = Cut(bytes);
    let answer = match (cut.u8()?, query.action) {
        (0, _) => Answer::NoRange,
        (1, _) => Answer::Restart,
        (2, Action::Read { .. }) => Answer::Pending,
        (3, Action::Read { allowed_bytes, .. }) => {
            let n = cut.u64()?;
            if n <= allowed_bytes.max(fly_paycore_chain_port::kernel::AUTOMATIC_BYTES) {
                return None;
            }
            Answer::Consent(n)
        }
        (4, Action::Read { cursor, .. }) => {
            let found = read_cursor(&mut cut)?;
            if found.archive.height > query.at.height
                || cursor.is_some_and(|expected| expected != found)
            {
                return None;
            }
            let more = read_flag(&mut cut)?;
            let n = usize::from(cut.u16()?);
            if n > LEAVES_PER_SEGMENT {
                return None;
            }
            let mut leaves: Vec<Leaf> = Vec::with_capacity(n);
            for _ in 0..n {
                let leaf = Leaf {
                    pos: cut.u64()?,
                    excess: cut.array()?,
                };
                if leaves.last().is_some_and(|old| old.pos >= leaf.pos) {
                    return None;
                }
                leaves.push(leaf);
            }
            Answer::Piece {
                cursor: found,
                leaves,
                more,
            }
        }
        (5, Action::Locate { cursor, .. }) => {
            let height = cut.u64()?;
            let exact = read_flag(&mut cut)?;
            if height > query.at.height
                || height > cursor.archive.height
                || (!exact && height != cursor.archive.height)
            {
                return None;
            }
            Answer::Located { height, exact }
        }
        _ => return None,
    };
    cut.done().then_some(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_ranges_and_checked_positions_fit_the_pipe() {
        let tip = Tip {
            height: 5,
            hash: [1; 32],
        };
        let cursor = Cursor {
            archive: tip,
            index: 9,
        };
        let query = Query {
            at: tip,
            made: 1,
            action: Action::Read {
                cursor: Some(cursor),
                allowed_bytes: 0,
            },
        };
        assert_eq!(decode_query(&encode_query(query)), Some(query));
        let answer = Answer::Piece {
            cursor,
            leaves: vec![Leaf {
                pos: 110,
                excess: [2; 33],
            }],
            more: true,
        };
        assert_eq!(
            encode_answer(&answer).and_then(|raw| decode_answer(query, &raw)),
            Some(answer)
        );
        let wrong = Answer::Piece {
            cursor: Cursor {
                index: 10,
                ..cursor
            },
            leaves: Vec::new(),
            more: true,
        };
        assert_eq!(
            encode_answer(&wrong).and_then(|raw| decode_answer(query, &raw)),
            None
        );
    }
}
