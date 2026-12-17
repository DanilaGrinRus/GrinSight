//! Local board photos. Only a newly encoded JPEG may leave this module.
//! A Slint Image stays on the window thread. Only bounded pixel buffers
//! and compressed bytes cross the channel from the codec worker.
use slint::{Image, Rgb8Pixel, SharedPixelBuffer, Timer};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

#[cfg(any(test, target_os = "android"))]
pub(crate) mod android;
mod codec;
#[cfg(not(target_os = "android"))]
mod picker;

#[derive(Clone)]
pub(crate) struct Photo {
    pub(crate) jpeg: Vec<u8>,
    pub(crate) image: Image,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Error {
    Read,
    TooLarge,
    Format,
    Busy,
}

type Selected = Result<Option<Photo>, Error>;
type Pixels = SharedPixelBuffer<Rgb8Pixel>;
type Prepared = Result<Option<(Vec<u8>, Pixels)>, Error>;

fn as_preview(result: Prepared) -> Selected {
    result.map(|photo| {
        photo.map(|(jpeg, pixels)| Photo {
            jpeg,
            image: Image::from_rgb8(pixels),
        })
    })
}

pub(crate) fn pick(camera: bool, done: impl FnOnce(Selected) + 'static) {
    #[cfg(target_os = "android")]
    android::ask(camera, done);

    #[cfg(not(target_os = "android"))]
    {
        thread_local! {
            static PICKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        if camera {
            return done(Err(Error::Read));
        }
        if PICKING.with(|flag| flag.replace(true)) {
            return done(Err(Error::Busy));
        }
        background(picker::choose, move |out| {
            PICKING.with(|flag| flag.set(false));
            done(as_preview(out))
        });
    }
}

pub(crate) fn decode(jpeg: Vec<u8>, done: impl FnOnce(Result<Image, Error>) + 'static) {
    background(
        move || codec::preview(&jpeg),
        move |out| done(out.map(Image::from_rgb8)),
    );
}

fn background<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
    done: impl FnOnce(Result<T, Error>) + 'static,
) {
    // The callback may own a Slint handle. Keep it on the UI thread even
    // if the worker could not start or the codec stopped unexpectedly.
    let (tx, rx) = mpsc::sync_channel(1);
    let started = std::thread::Builder::new()
        .name("board-photo".into())
        .spawn(move || {
            let _ = tx.send(work());
        });
    if started.is_err() {
        done(Err(Error::Busy));
    } else {
        poll(rx, done);
    }
}

fn poll<T: 'static>(rx: Receiver<Result<T, Error>>, done: impl FnOnce(Result<T, Error>) + 'static) {
    match rx.try_recv() {
        Ok(out) => done(out),
        Err(TryRecvError::Disconnected) => done(Err(Error::Format)),
        Err(TryRecvError::Empty) => {
            Timer::single_shot(Duration::from_millis(40), move || poll(rx, done))
        }
    }
}
