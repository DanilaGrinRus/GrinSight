//! Checked access to fixture data with a diagnostic at the call site.
use std::fmt::{self, Debug, Display};
use std::panic::Location;

pub type TestResult<T = ()> = Result<T, TestFailure>;

#[derive(Debug)]
pub struct TestFailure {
    context: String,
    location: &'static Location<'static>,
}

impl TestFailure {
    #[track_caller]
    pub fn new(context: impl Display) -> Self {
        Self {
            context: context.to_string(),
            location: Location::caller(),
        }
    }
}

impl Display for TestFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.location, self.context)
    }
}

impl std::error::Error for TestFailure {}

impl From<&str> for TestFailure {
    #[track_caller]
    fn from(context: &str) -> Self {
        Self::new(context)
    }
}

impl From<String> for TestFailure {
    #[track_caller]
    fn from(context: String) -> Self {
        Self::new(context)
    }
}

impl From<TestFailure> for String {
    fn from(error: TestFailure) -> Self {
        error.to_string()
    }
}

pub trait Checked<T> {
    #[track_caller]
    fn checked(self) -> TestResult<T>;
}

impl<T> Checked<T> for Option<T> {
    #[track_caller]
    fn checked(self) -> TestResult<T> {
        match self {
            Some(value) => Ok(value),
            None => Err(TestFailure::new("missing fixture value")),
        }
    }
}

impl<T, E: Debug> Checked<T> for Result<T, E> {
    #[track_caller]
    fn checked(self) -> TestResult<T> {
        match self {
            Ok(value) => Ok(value),
            Err(error) => Err(TestFailure::new(format_args!("fixture operation failed: {error:?}"))),
        }
    }
}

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
