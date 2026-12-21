//! Fixtures that also assert the error returned by a rejected operation.
#[path = "checked.rs"]
mod base;
pub use base::*;
use std::fmt::Debug;

pub trait CheckedError<E> {
    #[track_caller]
    fn checked_error(self) -> TestResult<E>;
}

impl<T: Debug, E> CheckedError<E> for Result<T, E> {
    #[track_caller]
    fn checked_error(self) -> TestResult<E> {
        match self {
            Err(error) => Ok(error),
            Ok(value) => Err(TestFailure::new(format_args!("expected an error, got {value:?}"))),
        }
    }
}
