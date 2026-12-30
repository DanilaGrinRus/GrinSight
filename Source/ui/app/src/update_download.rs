//! "Download the update" (ADR-081): the chain helper fetches the package on the
//! wallet's own route, the signature is checked with the key of this program,
//! and the file lies in the owner's Downloads. The owner installs it.
use crate::ui::{DownloadStage, ReleaseNews};
use crate::{fill, tr, update_install, App, Args, APP_VERSION};
use fly_update::fetch::{fetch, forget, place, renamed, Failure, Order};
use fly_update::{Asset, VerifiedAsset};
use slint::ComponentHandle;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

struct Context {
    folder: PathBuf,
    tor: PathBuf,
    helper: PathBuf,
    asset: Asset,
    /// Raised to stop the download that runs.
    stop: Mutex<Option<Arc<AtomicBool>>>,
    /// The file in Downloads and what it must be.
    ready: Mutex<Option<(PathBuf, VerifiedAsset)>>,
}

impl Context {
    fn stop(&self) {
        if let Ok(stop) = self.stop.lock() {
            if let Some(stop) = stop.as_ref() { stop.store(true, Ordering::SeqCst); }
        }
    }
}

pub(crate) struct Watch(Arc<Context>);

impl Drop for Watch {
    fn drop(&mut self) { self.0.stop(); }
}

fn why(failure: Failure) -> &'static str {
    match failure {
        Failure::Unavailable => tr("This release has no package for this system. Open the release page.",
            "В этом выпуске нет пакета для вашей системы. Откройте страницу выпуска."),
        Failure::Unsigned => tr("This release has no valid signature of the GrinSight authors, or some of its files are missing. Do not install it.",
            "У этого выпуска нет верной подписи авторов GrinSight или не хватает файлов. Не устанавливайте его."),
        Failure::Network => tr("The download broke off. Press again: it goes on from the same place.",
            "Скачивание прервалось. Нажмите ещё раз: оно продолжится с того же места."),
        Failure::Storage => tr("The file could not be saved. Check the free space and the Downloads folder.",
            "Файл не удалось сохранить. Проверьте свободное место и папку «Загрузки»."),
        Failure::Untrusted => tr("The signature or the sum of the package does not fit. The file is deleted. Do not install this release and tell the authors.",
            "Подпись или контрольная сумма пакета не сошлась. Файл удалён. Не ставьте этот выпуск и сообщите авторам."),
        Failure::Busy => tr("Another GrinSight window is downloading the update.", "Обновление уже скачивает другое окно GrinSight."),
        Failure::Cancelled => "",
    }
}

fn megabytes(bytes: u64) -> String { bytes.div_ceil(1_000_000).to_string() }

fn work(ctx: &Context, latest: &str, stop: &AtomicBool, mut progress: impl FnMut(u64, u64)) -> Result<(PathBuf, VerifiedAsset), Failure> {
    let folder = crate::export::downloads().ok_or(Failure::Storage)?;
    // the way of this very moment; a change of it ends the download
    let recipe = crate::live::release_recipe().ok_or(Failure::Network)?;
    let go = || !stop.load(Ordering::SeqCst) && crate::live::release_recipe().as_ref() == Some(&recipe);
    let order = Order {
        helper: &ctx.helper, folder: &ctx.folder, tor: &ctx.tor, bridges: &recipe.1, direct: recipe.0,
        current: APP_VERSION, version: latest, asset: ctx.asset,
    };
    let (package, trusted) = fetch(&order, &go, &mut progress)?;
    let placed = place(&package, &trusted, &folder);
    if placed.is_ok() { forget(&package); }
    Ok((placed?, trusted))
}

fn show(app: &App, stage: DownloadStage, note: &str) {
    let news = app.global::<ReleaseNews>();
    news.set_stage(stage);
    news.set_download_note(note.into());
}

fn begin(app: &App, ctx: &Arc<Context>) {
    let news = app.global::<ReleaseNews>();
    let latest = news.get_version().to_string();
    if news.get_stage() == DownloadStage::Running || latest.is_empty() { return; }
    let stop = Arc::new(AtomicBool::new(false));
    if let Ok(mut now) = ctx.stop.lock() { *now = Some(stop.clone()); }
    if let Ok(mut ready) = ctx.ready.lock() { *ready = None; }
    news.set_share(0.);
    news.set_untrusted(false);
    news.set_file("".into());
    show(app, DownloadStage::Running, tr("Connecting…", "Подключаемся…"));
    let (weak, ctx) = (app.as_weak(), ctx.clone());
    let begun = std::thread::Builder::new().name("update-download".into()).spawn(move || {
        let told = weak.clone();
        let wanted = latest.clone();
        let result = work(&ctx, &latest, &stop, |done, total| {
            let _ = told.upgrade_in_event_loop(move |app| {
                let news = app.global::<ReleaseNews>();
                if news.get_stage() != DownloadStage::Running { return; }
                #[allow(clippy::cast_precision_loss)]
                news.set_share(done as f32 / total as f32);
                news.set_download_note(fill(tr("{} of {} MB", "{} из {} МБ"), &[&megabytes(done), &megabytes(total)]).into());
            });
        });
        let _ = weak.upgrade_in_event_loop(move |app| match result {
            // hidden, or a newer one is out: this result is of no use any more
            _ if app.global::<ReleaseNews>().get_version() != wanted.as_str() => show(&app, DownloadStage::Idle, ""),
            Ok((path, trusted)) => {
                app.global::<ReleaseNews>().set_file(path.to_string_lossy().as_ref().into());
                show(&app, DownloadStage::Ready, if renamed(&path, &trusted) {
                    tr("Another file with the usual name was already in this folder. Open only the file named above.",
                        "В этой папке уже лежал другой файл с обычным именем. Открывайте только тот, что назван выше.")
                } else { "" });
                if let Ok(mut ready) = ctx.ready.lock() { *ready = Some((path, trusted)); }
            }
            Err(Failure::Cancelled) => show(&app, DownloadStage::Idle, ""),
            Err(failure) => {
                app.global::<ReleaseNews>().set_untrusted(failure.warns());
                show(&app, DownloadStage::Failed, why(failure));
            }
        });
    });
    if begun.is_err() { show(app, DownloadStage::Failed, why(Failure::Storage)); }
}

/// The sum is read once more before the folder opens: another program could
/// have changed the file since.
fn reveal(app: &App, ctx: &Context) {
    let Some((path, trusted)) = ctx.ready.lock().ok().and_then(|ready| ready.clone()) else { return };
    let weak = app.as_weak();
    let _ = std::thread::Builder::new().name("update-reveal".into()).spawn(move || {
        let good = trusted.verify_file(&path).is_ok();
        let opened = good && crate::live::show_file(&path);
        let _ = weak.upgrade_in_event_loop(move |app| {
            if !good {
                show(&app, DownloadStage::Failed, tr("The file in Downloads is gone or was changed. Download it again.",
                    "Файла в «Загрузках» нет, или он изменён. Скачайте его ещё раз."));
            } else if !opened {
                app.global::<ReleaseNews>().set_download_note(tr("The folder did not open. The file is where the line above says.",
                    "Папка не открылась. Файл лежит там, где указано выше.").into());
            }
        });
    });
}

/// `None`: this copy of the program is not one a release has a package for.
pub(crate) fn install(app: &App, args: &Args) -> Option<Watch> {
    args.host.as_ref()?;
    let asset = update_install::target(args)?.asset()?;
    let settings = crate::settings_path(args)?;
    let root = settings.parent()?;
    let helper = args.host_args.windows(2).find(|pair| pair.first().is_some_and(|flag| flag == "--chain"))?.get(1)?;
    let ctx = Arc::new(Context {
        folder: root.join("updates"), tor: crate::updates::shared_tor(root), helper: helper.into(), asset,
        stop: Mutex::new(None), ready: Mutex::new(None),
    });
    let news = app.global::<ReleaseNews>();
    news.set_can_download(fly_update::public_key_configured());
    news.set_download_how(if asset == Asset::WindowsPortable {
        tr("Close GrinSight and put this file in the place of the old one, next to the data folder.",
            "Закройте GrinSight и положите этот файл на место старого, рядом с папкой data.")
    } else if matches!(asset, Asset::LinuxTarGz | Asset::LinuxCompatTarGz) {
        tr("Close GrinSight and unpack this file over the folder of this version. Do not delete that folder: the wallet is in usr/lib/grinsight-wallet/data.",
            "Закройте GrinSight и распакуйте этот файл поверх папки этой версии. Саму папку не удаляйте: кошелёк лежит в usr/lib/grinsight-wallet/data.")
    } else {
        tr("Close GrinSight, open this file and install it over this version. The wallet data stays.",
            "Закройте GrinSight, откройте этот файл и установите поверх этой версии. Данные кошелька останутся.")
    }.into());
    let (weak, c) = (app.as_weak(), ctx.clone());
    news.on_download(move || {
        if let Some(app) = weak.upgrade().filter(|_| crate::live::selected_release_route().is_some()) { begin(&app, &c); }
    });
    let c = ctx.clone();
    news.on_cancel_download(move || c.stop());
    let (weak, c) = (app.as_weak(), ctx.clone());
    news.on_reveal(move || { if let Some(app) = weak.upgrade() { reveal(&app, &c); } });
    Some(Watch(ctx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_failure_is_said_and_a_bad_signature_is_a_warning() {
        for failure in [Failure::Unavailable, Failure::Unsigned, Failure::Network, Failure::Storage, Failure::Untrusted, Failure::Busy] {
            assert!(why(failure).ends_with('.'), "{failure:?}");
        }
        for failure in [Failure::Untrusted, Failure::Unsigned] {
            assert!(failure.warns() && why(failure).contains("Do not install"));
        }
        assert!(!Failure::Unavailable.warns() && !why(Failure::Unsigned).contains("page"), "nobody is sent to the page of a forged release");
        assert!(why(Failure::Cancelled).is_empty());
        assert_eq!(megabytes(92_752_384), "93");
    }
}
