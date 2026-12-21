//! Select a renderer before creating Slint's first window. Both Windows launchers
//! enter here. Keep driver failures independent of wallet and profile recovery.
use crate::ui::{App, Settings};
use slint::ComponentHandle;
use std::{
    cell::RefCell,
    fs::{self, File},
    io,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

const GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Choice {
    Auto,
    Manual,
    Compatibility,
    Recovery,
    Unavailable,
    Override(&'static str),
}

impl Choice {
    fn name(self) -> &'static str {
        match self {
            Self::Auto => "skia",
            Self::Override(value) => value,
            _ => "software",
        }
    }

    fn reason(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "preference",
            Self::Compatibility => "linux-compat",
            Self::Recovery => "two-early-exits",
            Self::Unavailable => "state-unavailable",
            Self::Override(_) => "environment",
        }
    }
}

// A separate lock survives atomic replacement of the settings file. It is
// released by the OS on a driver abort, leaving the unfinished attempt on disk.
struct Startup {
    path: PathBuf,
    lock: Option<File>,
}

impl Startup {
    fn acquire(&mut self) -> io::Result<()> {
        if self.lock.is_none() {
            let dir = super::settings_directory(&self.path);
            fs::create_dir_all(dir)?;
            let file = File::options().create(true).truncate(false).write(true).read(true)
                .open(dir.join("renderer.lock"))?;
            file.try_lock()?;
            self.lock = Some(file);
        }
        Ok(())
    }

    fn save(&self, value: &str) -> io::Result<()> {
        super::sync_settings_directory(&super::replace_settings(&self.path, value)?)
    }

    fn stored(&self) -> io::Result<String> {
        match fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.is_file() && meta.len() <= 16 => fs::read_to_string(&self.path),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    fn begin(&mut self) -> io::Result<Choice> {
        self.acquire()?;
        let state = self.stored()?;
        match state.trim() {
            "software" => return Ok(Choice::Manual),
            "2" => return Ok(Choice::Recovery),
            "1" => self.save("2")?,
            "" | "0" => self.save("1")?,
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
        Ok(Choice::Auto)
    }

    fn choose(&mut self, software: bool) -> io::Result<()> {
        self.acquire()?;
        let result = self.save(if software { "software" } else { "0" });
        self.lock = None;
        result
    }

    fn ready(&mut self) {
        if self.lock.is_some() {
            // Only the pending automatic attempt can own the lock here.
            let _ = self.save("0");
            self.lock = None;
        }
    }
}

pub(super) struct Renderer {
    choice: Choice,
    startup: Option<Rc<RefCell<Startup>>>,
}

impl Renderer {
    pub(super) fn start(settings: Option<PathBuf>) -> Result<Self, slint::PlatformError> {
        let mut startup = settings.map(|path| Startup {
            path: path.with_file_name("renderer.txt"),
            lock: None,
        });
        let choice = match std::env::var("GRINSIGHT_RENDERER").as_deref() {
            _ if cfg!(all(target_os = "linux", not(feature = "linux-skia"))) => Choice::Compatibility,
            Ok("software") => Choice::Override("software"),
            Ok("skia") => Choice::Override("skia"),
            _ => match startup.as_mut() {
                Some(state) => state.begin().unwrap_or(Choice::Unavailable),
                None => Choice::Unavailable,
            },
        };
        if choice != Choice::Auto {
            if let Some(state) = &mut startup {
                state.lock = None;
            }
        }
        select(choice.name())?;
        Ok(Self { choice, startup: startup.map(|s| Rc::new(RefCell::new(s))) })
    }

    fn software_preference(&self) -> bool {
        // The switch controls the next ordinary start. An override or a
        // second instance using software does not change the saved choice.
        match self.choice {
            Choice::Override(_) | Choice::Unavailable => self.startup.as_ref().is_some_and(|s| {
                s.borrow().stored().is_ok_and(|v| matches!(v.trim(), "software" | "2"))
            }),
            choice => choice.name() == "software",
        }
    }

    pub(super) fn wire(&self, app: &App) {
        let settings = app.global::<Settings>();
        settings.set_renderer_available(self.startup.is_some() && self.choice != Choice::Compatibility);
        settings.set_renderer_safe_mode(self.choice == Choice::Recovery);
        settings.set_renderer_software(self.software_preference());
        if let Some(state) = self.startup.clone() {
            settings.on_choose_renderer(move |software| state.borrow_mut().choose(software).is_ok());
        }
    }

    pub(super) fn shown(&self, app: &App) {
        let state = self.startup.clone();
        let reason = self.choice.reason();
        let actual = renderer_name(app);
        if let Some(state) = state {
            let path = state.borrow().path.with_file_name("renderer.log");
            let entry = format!("renderer={actual} requested={} reason={reason}\n", self.choice.name());
            let _ = super::replace_settings(&path, &entry);
            if self.choice == Choice::Auto {
                // Count five seconds in the event loop. Initialization before
                // run_event_loop can itself take longer on a slow machine.
                slint::Timer::single_shot(Duration::ZERO, move || {
                    slint::Timer::single_shot(GRACE, move || state.borrow_mut().ready());
                });
            }
        }
    }

    pub(super) fn closed(&self) {
        if let Some(state) = &self.startup {
            state.borrow_mut().ready();
        }
    }
}

pub(super) fn select(name: &str) -> Result<(), slint::PlatformError> {
    slint::BackendSelector::new().backend_name("winit".into()).renderer_name(name.into()).select()
}

pub(super) fn renderer_name(app: &App) -> &'static str {
    // In our pinned Slint 1.19.1 only Skia supports transformations. Recheck
    // this when changing renderers. A rendering notifier would force an extra
    // GPU flush per frame and disable partial redraws. Skia can also use a CPU.
    let window = slint::private_unstable_api::re_exports::WindowInner::from_pub(app.window());
    if window.window_adapter().renderer().supports_transformations() {
        "skia"
    } else {
        "software"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn new(root: &Path) -> Startup {
        Startup { path: root.join("renderer.txt"), lock: None }
    }

    #[test]
    fn two_aborts_use_software_until_explicit_retry() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        for _ in 0..2 {
            assert_eq!(new(dir).begin()?, Choice::Auto);
        }
        for _ in 0..3 {
            assert_eq!(new(dir).begin()?, Choice::Recovery);
        }
        new(dir).choose(false)?;
        assert_eq!(new(dir).begin()?, Choice::Auto);
        Ok(())
    }

    #[test]
    fn clean_exit_and_explicit_choice_take_priority_over_timer() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        for _ in 0..4 {
            let mut start = new(dir);
            assert_eq!(start.begin()?, Choice::Auto);
            start.ready();
        }
        let mut start = new(dir);
        assert_eq!(start.begin()?, Choice::Auto);
        start.choose(true)?;
        start.ready();
        assert_eq!(new(dir).begin()?, Choice::Manual);
        Ok(())
    }

    #[test]
    fn second_instance_cannot_clear_a_pending_start() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let mut start = new(dir);
        assert_eq!(start.begin()?, Choice::Auto);
        assert!(new(dir).begin().is_err());
        assert!(new(dir).choose(false).is_err());
        drop(start);
        assert_eq!(new(dir).begin()?, Choice::Auto);
        assert_eq!(new(dir).begin()?, Choice::Recovery);
        Ok(())
    }

    #[test]
    fn temporary_mode_shows_the_saved_preference() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let mut renderer = Renderer {
            choice: Choice::Override("skia"),
            startup: Some(Rc::new(RefCell::new(new(dir)))),
        };
        new(dir).choose(true)?;
        assert!(renderer.software_preference());
        new(dir).choose(false)?;
        let mut first = new(dir);
        first.begin()?;
        renderer.choice = Choice::Unavailable;
        assert!(!renderer.software_preference());
        renderer.choice = Choice::Override("software");
        assert!(!renderer.software_preference());
        Ok(())
    }

    #[test]
    fn invalid_or_unwritable_state_fails_without_changing_it() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut start = new(temp.path());
        fs::write(&start.path, "bad")?;
        assert!(start.begin().is_err());
        assert!(new(&start.path).begin().is_err());
        assert_eq!(fs::read_to_string(&start.path)?, "bad");
        Ok(())
    }
}
