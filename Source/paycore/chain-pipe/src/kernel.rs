use fly_paycore_chain_port::{
    kernel::{Action, Coverage, Cursor, Leaf, LEAVES_PER_SEGMENT},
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
    bytes.push(match cursor.coverage {
        Coverage::Complete => 1,
        Coverage::MissingPrefix => 2,
    });
}

fn read_cursor(cut: &mut Cut<'_>) -> Option<Cursor> {
    Some(Cursor {
        archive: read_tip(cut)?,
        index: cut.u64()?,
        coverage: match cut.u8()? {
            1 => Coverage::Complete,
            2 => Coverage::MissingPrefix,
            _ => return None,
        },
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
            if leaves.is_empty() || leaves.len() > LEAVES_PER_SEGMENT {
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
    let answer = match cut.u8()? {
        0 => Answer::NoRange,
        1 => Answer::Restart,
        2 => Answer::Pending,
        3 => Answer::Consent(cut.u64()?),
        4 => {
            let found = read_cursor(&mut cut)?;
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
                leaves.push(leaf);
            }
            Answer::Piece {
                cursor: found,
                leaves,
                more,
            }
        }
        5 => Answer::Located { height: cut.u64()?, exact: read_flag(&mut cut)? },
        _ => return None,
    };
    (cut.done() && answer.answers(query)).then_some(answer)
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
            coverage: Coverage::Complete,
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
            leaves: vec![Leaf { pos: 110, excess: [2; 33] }],
            more: true,
        };
        assert_eq!(
            encode_answer(&wrong).and_then(|raw| decode_answer(query, &raw)),
            None
        );
    }

    #[test]
    fn kernel_coverage_survives_paging_and_cannot_change_mid_search() {
        let at = Tip { height: 50, hash: [1; 32] };
        let cursor = Cursor { archive: at, index: 9, coverage: Coverage::MissingPrefix };
        let read = |cursor| Query {
            at,
            made: 3,
            action: Action::Read { cursor, allowed_bytes: 0 },
        };
        let answer = Answer::Piece {
            cursor,
            leaves: vec![Leaf { pos: 38_000, excess: [8; 33] }],
            more: false,
        };
        let query = read(Some(cursor));
        assert_eq!(decode_query(&encode_query(query)), Some(query));
        let round_trip = |q| encode_answer(&answer).and_then(|raw| decode_answer(q, &raw));
        assert_eq!(round_trip(read(None)), Some(answer.clone()));
        assert_eq!(round_trip(query), Some(answer.clone()));
        assert_eq!(round_trip(read(Some(Cursor { coverage: Coverage::Complete, ..cursor }))), None);
        assert_eq!(decode_answer(query, &[0]), None);
        let locate = Query { action: Action::Locate { cursor, pos: 38_000 }, ..query };
        assert_eq!(decode_query(&encode_query(locate)), Some(locate));
        assert_eq!(decode_answer(locate, &[0]), None);
    }
}
