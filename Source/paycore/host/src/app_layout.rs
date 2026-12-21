//! Desktop data locations. A new name may already belong to another product.

#[path = "profile_collection.rs"]
pub(crate) mod profile_collection;
pub(crate) use profile_collection::ProfileSearch;

pub(crate) struct Layout {
    pub(crate) data: Option<PathBuf>,
    pub(crate) guard: GuardRoots,
    pub(crate) notice: Option<Notice>,
}

fn finish_layout(data: Option<PathBuf>, guard: GuardRoots, notice: Option<Notice>) -> Layout {
    Layout { data, guard, notice }
}

#[test]
fn unsupported_platform_cannot_select_or_replace_a_profile() {
    assert!(ProfileSearch::remembered("unsupported").is_err());
    assert!(ProfileSearch::reset_choice("unsupported").is_err());
    assert!(ProfileSearch::discover("unsupported", None).is_err());
}

include!("desktop_paths.rs");
