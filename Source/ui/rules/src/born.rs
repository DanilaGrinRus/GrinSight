//! The month a search began in: a wallet restored in 0.6.8 may have been told
//! when its words were made (ADR-088). Since 0.6.9 nobody is asked (ADR-094).

/// `02.2025` for 202502: the same in every language.
pub fn shown(month: u32) -> String {
    format!("{:02}.{}", month.checked_rem(100).unwrap_or_default(), month.checked_div(100).unwrap_or_default())
}

#[cfg(test)]
#[test]
fn a_month_is_shown_with_its_year() { assert_eq!(shown(202_502), "02.2025"); }
