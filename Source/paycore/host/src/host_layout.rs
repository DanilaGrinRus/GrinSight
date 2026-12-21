//! The host resolves the guard for an explicit profile. Desktop discovery and
//! migration notices belong to the UI.

pub(crate) struct Layout {
    pub(crate) guard: GuardRoots,
}

fn finish_layout(_: Option<PathBuf>, guard: GuardRoots, _: Option<Notice>) -> Layout {
    Layout { guard }
}

include!("desktop_paths.rs");
