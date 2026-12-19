//! Discover and move desktop wallets while the password screen is open.

use super::{checkpoint, end_session, spawn, start_latest_network, with, Notes, HOST};
use crate::app_layout::{profile_collection::ProfileStatus, GuardRoots, ProfileSearch};
use crate::ui::{App, ProfileSearchRow};
use crate::{model, tr};
use slint::ComponentHandle;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Search = Arc<Mutex<Option<ProfileSearch>>>;

struct Launch {
    host: PathBuf,
    args: Vec<String>,
    installed: bool,
}

impl Launch {
    fn current_data(&self) -> Option<&Path> {
        self.args.windows(2).find_map(|pair| match pair {
            [option, profile] if option == "--profile" => Path::new(profile).parent(),
            _ => None,
        })
    }
}

fn may_change(app: &App) -> bool {
    app.get_page() == 0 && !app.get_busy() && !app.get_profile_search_busy()
}

fn status_text(status: ProfileStatus) -> &'static str {
    match status {
        ProfileStatus::Ready => tr("Ready to move", "Можно перенести"),
        ProfileStatus::Collected => tr("In the new folder", "В новой папке"),
        ProfileStatus::GuardMissing => tr(
            "Wallet protection was not found",
            "Защита кошелька не найдена",
        ),
        ProfileStatus::Ambiguous => tr("Several copies were found", "Найдено несколько копий"),
        ProfileStatus::Unavailable => tr("This profile is unavailable", "Этот профиль недоступен"),
    }
}

fn show(app: &App, search: &ProfileSearch, current: Option<&Path>) {
    let rows: Vec<_> = search
        .candidates
        .iter()
        .map(|candidate| {
            let active = current == Some(candidate.data.as_path());
            let hint = if active && candidate.status == ProfileStatus::Collected {
                tr("Currently selected", "Сейчас выбран")
            } else {
                status_text(candidate.status)
            };
            let hint = candidate
                .network
                .as_ref()
                .map_or_else(|| hint.to_owned(), |network| format!("{network} · {hint}"));
            ProfileSearchRow {
                path: candidate.data.to_string_lossy().as_ref().into(),
                hint: hint.into(),
                move_allowed: candidate.status == ProfileStatus::Ready,
                select_allowed: candidate.status == ProfileStatus::Collected && !active,
            }
        })
        .collect();
    app.set_profile_search_note(if rows.is_empty() {
        tr(
            "No profiles were found in the known folders.",
            "В известных папках профили не найдены.",
        )
        .into()
    } else {
        "".into()
    });
    app.set_profile_search_rows(model(rows));
}

fn scan(app: &App, state: Search, launch: Arc<Launch>) {
    if !may_change(app) {
        return;
    }
    let portable_data = launch.current_data().map(Path::to_path_buf);
    app.set_profile_search_busy(true);
    app.set_profile_search_rows(model(Vec::<ProfileSearchRow>::new()));
    app.set_profile_search_note(tr("Looking for profiles…", "Ищем профили…").into());
    spawn(
        app,
        move || ProfileSearch::discover(std::env::consts::OS, portable_data.as_deref()),
        move |app, result| {
            app.set_profile_search_busy(false);
            if let Ok(mut current) = state.lock() {
                *current = result.ok();
                if let Some(search) = &*current {
                    show(app, search, launch.current_data());
                    return;
                }
            }
            app.set_profile_search_note(
                tr(
                    "Could not search for profiles.",
                    "Не удалось выполнить поиск профилей.",
                )
                .into(),
            );
        },
    );
}

fn selection_args(base: &[String], profile: &Path, guard: &GuardRoots) -> Vec<String> {
    let mut filtered = Vec::new();
    let mut args = base.iter();
    while let Some(option) = args.next() {
        if matches!(
            option.as_str(),
            "--profile" | "--guard-dir" | "--previous-guard-dir"
        ) {
            args.next();
        } else {
            filtered.push(option.clone());
        }
    }
    filtered.extend([
        "--profile".into(),
        profile.to_string_lossy().into_owned(),
        "--guard-dir".into(),
        guard.primary.to_string_lossy().into_owned(),
    ]);
    if let Some(previous) = &guard.previous {
        filtered.extend([
            "--previous-guard-dir".into(),
            previous.to_string_lossy().into_owned(),
        ]);
    }
    filtered
}

fn open_selected(launch: &Launch, profile: &Path, guard: &GuardRoots) -> io::Result<()> {
    // Start a fresh window so Tor, the language and payment preferences
    // are all read from the selected profile before the next unlock.
    let executable = std::env::current_exe()?;
    std::process::Command::new(executable)
        .arg("--host")
        .arg(&launch.host)
        .args(launch.installed.then_some("--installed-layout"))
        .args(selection_args(&launch.args, profile, guard))
        .spawn()?;
    let _ = slint::quit_event_loop();
    Ok(())
}

fn choose(app: &App, state: Search, launch: Arc<Launch>, index: i32, move_profile: bool) {
    if !may_change(app) {
        return;
    }
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    app.set_busy(true);
    app.set_profile_search_busy(true);
    app.set_profile_search_note(
        tr(
            "Opening the selected profile…",
            "Открываем выбранный профиль…",
        )
        .into(),
    );
    checkpoint::interrupt_export(app);
    end_session(Some(app));
    let notes: Option<Notes> = with(|flow| {
        flow.client = None;
        flow.notes.clone()
    });
    let host = HOST.with(|host| host.borrow_mut().take());
    let installed = launch.installed;
    spawn(
        app,
        move || {
            drop(host);
            let search = state
                .lock()
                .map_err(|_| io::Error::other("profile search failed"))?;
            let search = search
                .as_ref()
                .ok_or_else(|| io::Error::other("profile search is not ready"))?;
            let selected = if move_profile {
                search.collect(index)
            } else {
                search.select(index)
            }?;
            if installed {
                // Search selects the first wallet of its root. A slot saved
                // on a previous visit must not override this choice on restart.
                crate::wallets::choose(&selected.profile, 1)?;
                search.remember(&selected.profile)?;
            }
            Ok::<_, io::Error>((selected.profile, selected.guard))
        },
        move |app, result| {
            let result =
                result.and_then(|(profile, guard)| open_selected(&launch, &profile, &guard));
            if let Err(error) = result {
                app.set_busy(false);
                app.set_profile_search_busy(false);
                if let Some(notes) = notes {
                    start_latest_network(app, &notes);
                }
                let note = if error.kind() == io::ErrorKind::WouldBlock {
                    tr(
                        "Close other copies of GrinSight and try again.",
                        "Закройте другие копии GrinSight и повторите.",
                    )
                } else {
                    tr(
                        "Could not open this profile. Search again.",
                        "Не удалось открыть этот профиль. Повторите поиск.",
                    )
                };
                app.set_profile_search_note(note.into());
            }
        },
    );
}

pub(crate) fn wire(app: &App, host: &Path, args: &[String], installed: bool) {
    app.set_profile_search_enabled(true);
    let state: Search = Arc::default();
    let launch = Arc::new(Launch {
        host: host.to_path_buf(),
        args: args.to_vec(),
        installed,
    });
    let weak = app.as_weak();
    let scan_state = Arc::clone(&state);
    let scan_launch = Arc::clone(&launch);
    app.on_find_profiles(move || {
        if let Some(app) = weak.upgrade() {
            scan(&app, Arc::clone(&scan_state), Arc::clone(&scan_launch));
        }
    });
    let weak = app.as_weak();
    let move_state = Arc::clone(&state);
    let move_launch = Arc::clone(&launch);
    app.on_move_profile(move |index| {
        if let Some(app) = weak.upgrade() {
            choose(
                &app,
                Arc::clone(&move_state),
                Arc::clone(&move_launch),
                index,
                true,
            );
        }
    });
    let weak = app.as_weak();
    app.on_select_profile(move |index| {
        if let Some(app) = weak.upgrade() {
            if index == -1 && launch.installed && app.get_profile_unavailable() && may_change(&app) {
                let opened = ProfileSearch::reset_choice(std::env::consts::OS).and_then(|_| {
                    std::process::Command::new(std::env::current_exe()?)
                        .arg("--installed-layout").spawn()
                });
                if opened.is_ok() {
                    app.set_busy(true);
                    let _ = slint::quit_event_loop();
                } else {
                    app.set_login_error(tr(
                        "Could not open this profile. Search again.",
                        "Не удалось открыть этот профиль. Повторите поиск.",
                    ).into());
                }
                return;
            }
            choose(&app, Arc::clone(&state), Arc::clone(&launch), index, false);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choosing_a_profile_replaces_the_old_profile_and_guard_flags() {
        let base = [
            "--chain",
            "helper",
            "--guard-dir",
            "old-guard",
            "--profile",
            "old",
            "--previous-guard-dir",
            "older-guard",
            "--relay",
            "relay",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        let guard = GuardRoots {
            primary: PathBuf::from("new-guard"),
            previous: Some(PathBuf::from("retained-guard")),
        };
        assert_eq!(
            selection_args(&base, Path::new("new-profile"), &guard),
            [
                "--chain",
                "helper",
                "--relay",
                "relay",
                "--profile",
                "new-profile",
                "--guard-dir",
                "new-guard",
                "--previous-guard-dir",
                "retained-guard",
            ]
        );
    }
}
