//! Photo transfers use the board's route, never the wallet keys. Keep only
//! one outstanding transfer and a short-lived, single-use answer in RAM.
use super::{
    hex, module_error, now, text, Draft, HostFail, Job, Request, Response, Route, Saved, Service,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use fly_paycore_board_pipe::{
    valid_photo_host, valid_photos, Category, Photo, MAX_PHOTO_BYTES, PHOTO_HOSTS,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

// Allow one existing board call to finish. Do not carry stale UI requests
// across a long suspension, a network change or a service restart.
const QUEUE_WAIT: Duration = Duration::from_secs(46);
const RESULT_TTL: Duration = Duration::from_secs(20);

/// Upper bound before uploading anything. The host chooses a 16-byte hex
/// identifier. Use the full decimal width for times and the mined nonce.
/// Keep the final signed-event check in the transport as well.
pub(super) fn fits_event(draft: &Draft, locale: &str, count: usize, host: &str) -> bool {
    use fly_paycore_board_pipe::{listing_warning, location_tag, MAX_EVENT, PROOF_BITS};
    let Some(board) = super::board_identity::identity() else {
        return false;
    };
    let coordinate = format!("30078:{}:{}", board.public_key, board.identifier);
    let wide = u64::MAX.to_string();
    let mut tags = vec![
        json!(["d", "0".repeat(32)]),
        json!(["title", draft.title]),
        json!(["published_at", wide]),
        json!(["expiration", wide]),
        json!(["a", coordinate]),
        json!(["t", draft.category.tag()]),
        json!(["t", "grin"]),
    ];
    if let Some(place) = &draft.location {
        let Some(tag) = location_tag(place) else {
            return false;
        };
        tags.push(json!(["location", place]));
        tags.push(json!(["t", tag]));
    }
    tags.extend(draft.tags.iter().map(|tag| json!(["t", tag])));
    if let Some(price) = &draft.price {
        tags.push(json!(["price", price, "GRIN"]));
    }
    let photo = Photo { host: host.to_owned(), sha256: "0".repeat(64) };
    tags.extend((0..count).map(|_| json!(["image", photo.url()])));
    tags.push(json!(["nonce", wide, PROOF_BITS.to_string()]));
    let event = json!({
        "kind": 30402, "pubkey": "0".repeat(64), "created_at": u64::MAX,
        "id": "0".repeat(64), "sig": "0".repeat(128), "tags": tags,
        "content": format!("{}\n\n{}", draft.text, listing_warning(locale)),
    });
    serde_json::to_vec(&event).is_ok_and(|bytes| bytes.len() <= MAX_EVENT)
}

fn invalid() -> HostFail {
    module_error("board_photo")
}

impl Saved {
    pub(super) fn photo_host(&self) -> &str {
        let [default, _] = PHOTO_HOSTS;
        self.photo_host.as_deref().unwrap_or(default)
    }

    pub(super) fn configure_photos(&mut self, params: &Value) -> Result<(), HostFail> {
        if let Some(value) = params.get("photo_host") {
            let host = value
                .as_str()
                .filter(|host| valid_photo_host(host))
                .ok_or_else(invalid)?;
            let [default, _] = PHOTO_HOSTS;
            self.photo_host = (host != default).then(|| host.to_owned());
        }
        if let Some(value) = params.get("auto_photos") {
            self.auto_photos = value.as_bool().ok_or_else(invalid)?;
        }
        Ok(())
    }

    fn permitted_host(&self, host: &str) -> bool {
        valid_photo_host(host) && (PHOTO_HOSTS.contains(&host) || host == self.photo_host())
    }

    pub(super) fn validate_photos(&self, draft: &Draft) -> Result<(), HostFail> {
        if !valid_photos(&draft.photos)
            || (!draft.photos.is_empty() && draft.category == Category::People)
            || draft
                .photos
                .iter()
                .any(|photo| !self.permitted_host(&photo.host))
        {
            return Err(invalid());
        }
        Ok(())
    }
}

// A helper must return the exact bytes of the selected file. Both the
// untrusted network response and the interface input have a wire limit.
fn digest(encoded: &str) -> Option<String> {
    if encoded.len() > MAX_PHOTO_BYTES.div_ceil(3).saturating_mul(4) {
        return None;
    }
    let jpeg = STANDARD.decode(encoded).ok()?;
    if jpeg.len() > MAX_PHOTO_BYTES
        || !jpeg.starts_with(&[0xff, 0xd8, 0xff])
        || !jpeg.ends_with(&[0xff, 0xd9])
    {
        return None;
    }
    Some(hex(&Sha256::digest(jpeg)))
}

pub(super) struct Work {
    ticket: String,
    expected: Photo,
    upload: bool,
    automatic: bool,
    direct: bool,
    queued_at: Instant,
    canceled: bool,
}

struct Answer {
    ticket: String,
    at: Instant,
    value: Value,
}

#[derive(Default)]
pub(super) struct Transfers {
    queued: Option<(Work, Request)>,
    answer: Option<Answer>,
}

impl Transfers {
    pub(super) fn queued_upload(&self) -> bool {
        self.queued.as_ref().is_some_and(|(work, _)| work.upload)
    }

    pub(super) fn expire(&mut self) {
        if self
            .queued
            .as_ref()
            .is_some_and(|(work, _)| work.queued_at.elapsed() >= QUEUE_WAIT)
        {
            self.queued = None;
        }
        if self
            .answer
            .as_ref()
            .is_some_and(|answer| answer.at.elapsed() >= RESULT_TTL)
        {
            self.answer = None;
        }
    }
}

impl Work {
    pub(super) fn is_upload(&self) -> bool {
        self.upload
    }
}

impl Service {
    fn known_photo(&self, photo: &Photo) -> bool {
        if self
            .saved
            .own
            .values()
            .any(|item| item.view.photos.contains(photo))
        {
            return true;
        }
        let time = now();
        self.feed
            .iter()
            .flatten()
            .chain(self.saved.favorites.values().map(|entry| &entry.view))
            .chain(self.saved.bookmarks.values())
            .any(|item| {
                !item.sold
                    && item.expires_at > time
                    && !self.saved.hidden.contains(&item.author)
                    && item.category != Some(Category::People)
                    && item.photos.contains(photo)
            })
    }

    fn permitted_transfer(&self, work: &Work) -> bool {
        let Some(config) = self.active_config.as_ref() else {
            return false;
        };
        !work.canceled
            && self.saved.enabled
            && !config.backup_only
            && work.direct == (config.route == Route::Direct)
            && (!work.automatic || (self.saved.auto_photos && !work.direct && !work.upload))
            && work.expected.valid()
            && self.saved.permitted_host(&work.expected.host)
            && if work.upload {
                work.expected.host == self.saved.photo_host()
            } else {
                self.known_photo(&work.expected)
            }
    }

    pub(super) fn start_photo(&mut self, method: &str, params: Value) -> Result<Value, HostFail> {
        let confirmed = self.ready_for_action(&params)?;
        self.queue_photo(method, params, confirmed)
    }

    pub(super) fn queue_photo(
        &mut self,
        method: &str,
        mut params: Value,
        confirmed: bool,
    ) -> Result<Value, HostFail> {
        self.photos.expire();
        if self.photos.queued.is_some()
            || self.photos.answer.is_some()
            || matches!(self.in_flight, Some(Job::Photo(_)))
        {
            return Err(module_error("board_busy"));
        }
        let direct = self
            .active_config
            .as_ref()
            .is_some_and(|c| c.route == Route::Direct);
        if direct && !confirmed {
            return Err(module_error("board_direct_consent"));
        }
        let automatic = params
            .get("automatic")
            .map(|v| v.as_bool().ok_or_else(invalid))
            .transpose()?
            .unwrap_or(false);
        let upload = method == "photo_upload";
        let (expected, request) = if upload {
            let host = text(&params, "host")?.to_owned();
            let Some(Value::String(data)) = params.get_mut("data").map(Value::take) else {
                return Err(invalid());
            };
            let expected = Photo {
                host: host.clone(),
                sha256: digest(&data).ok_or_else(invalid)?,
            };
            (
                expected,
                Request::UploadPhoto {
                    host,
                    data,
                    direct_confirmed: direct && confirmed,
                },
            )
        } else if method == "photo_download" {
            let photo: Photo =
                serde_json::from_value(params.get_mut("photo").ok_or_else(invalid)?.take())
                    .map_err(|_| invalid())?;
            (
                photo.clone(),
                Request::DownloadPhoto {
                    photo,
                    direct_confirmed: direct && confirmed,
                },
            )
        } else {
            return Err(invalid());
        };
        let ticket = hex(crate::random::<16>()?.as_ref());
        let work = Work {
            ticket: ticket.clone(),
            expected,
            upload,
            automatic,
            direct,
            queued_at: Instant::now(),
            canceled: false,
        };
        if !self.permitted_transfer(&work) {
            return Err(invalid());
        }
        self.photos.queued = Some((work, request));
        self.start_job();
        Ok(json!({"ticket":ticket}))
    }

    pub(super) fn next_photo(&mut self) -> Option<(Job, Request)> {
        self.photos.expire();
        let (work, request) = self.photos.queued.take()?;
        self.permitted_transfer(&work)
            .then_some((Job::Photo(work), request))
    }

    pub(super) fn complete_photo(&mut self, work: Work, response: Response) {
        if !self.permitted_transfer(&work) {
            return;
        }
        let value = match response {
            Response::UploadedPhoto { photo } if work.upload && photo == work.expected => {
                json!({"state":"ready","photo":photo})
            }
            Response::DownloadedPhoto { data }
                if !work.upload && digest(&data).as_ref() == Some(&work.expected.sha256) =>
            {
                json!({"state":"ready","data":data})
            }
            _ => return,
        };
        self.photos.answer = Some(Answer {
            ticket: work.ticket,
            at: Instant::now(),
            value,
        });
    }

    // Never drop the in-flight slot while the helper is responding. A PUT
    // already on the wire cannot be recalled, but its reply can be discarded.
    pub(super) fn cancel_photo(&mut self, ticket: &str) {
        self.photos
            .queued
            .take_if(|(work, _)| work.ticket == ticket);
        self.photos.answer.take_if(|answer| answer.ticket == ticket);
        if let Some(Job::Photo(work)) = &mut self.in_flight {
            if work.ticket == ticket {
                work.canceled = true;
            }
        }
    }

    pub(super) fn photo_result(&mut self, ticket: &str) -> Value {
        self.photos.expire();
        if self
            .photos
            .queued
            .as_ref()
            .is_some_and(|(work, _)| work.ticket == ticket)
            || matches!(&self.in_flight, Some(Job::Photo(work)) if !work.canceled && work.ticket == ticket)
        {
            return json!({"state":"pending"});
        }
        if let Some(answer) = self.photos.answer.take_if(|answer| answer.ticket == ticket) {
            return answer.value;
        }
        json!({"state":"failed"})
    }
}
