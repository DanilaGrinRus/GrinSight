//! The picture cache and the network budget have different lifetimes.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(3600);
const RETRY: Duration = Duration::from_secs(600);
const ALLOWANCE: usize = 64;

pub(super) struct Cache<T> {
    images: VecDeque<(String, T)>,
    // Completed transfers still consume a slot. Only failures need a URL.
    attempts: VecDeque<(Instant, Option<String>)>,
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self {
            images: VecDeque::new(),
            attempts: VecDeque::new(),
        }
    }
}

impl<T> Cache<T> {
    pub(super) fn get(&self, url: &str) -> Option<&T> {
        self.images
            .iter()
            .find(|(name, _)| name == url)
            .map(|(_, image)| image)
    }

    pub(super) fn remember(&mut self, url: String, image: T) {
        for (_, name) in &mut self.attempts {
            if name.as_deref() == Some(&url) {
                *name = None;
            }
        }
        self.images.retain(|(name, _)| name != &url);
        if self.images.len() >= 6 {
            self.images.pop_front();
        }
        self.images.push_back((url, image));
    }

    pub(super) fn eligible(&self, url: &str, now: Instant) -> bool {
        self.get(url).is_none()
            && (self.attempts.len() < ALLOWANCE
                || self
                    .attempts
                    .front()
                    .is_some_and(|(time, _)| now.saturating_duration_since(*time) >= WINDOW))
            && !self.attempts.iter().any(|(time, key)| {
                key.as_deref() == Some(url) && now.saturating_duration_since(*time) < RETRY
            })
    }

    pub(super) fn begin(&mut self, url: &str, now: Instant) -> bool {
        if !self.eligible(url, now) {
            return false;
        }
        while self
            .attempts
            .front()
            .is_some_and(|(time, _)| now.saturating_duration_since(*time) >= WINDOW)
        {
            self.attempts.pop_front();
        }
        self.attempts.push_back((now, Some(url.to_owned())));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_from_gallery() {
        let now = Instant::now();
        let mut cache = Cache::default();
        for i in 0..5 {
            assert!(cache.begin(&i.to_string(), now));
            cache.remember(i.to_string(), i);
        }
        for i in 5..10 {
            cache.remember(i.to_string(), i);
        }
        assert_eq!(cache.images.len(), 6);
        for i in 0..5 {
            let url = i.to_string();
            if cache.get(&url).is_none() {
                assert!(cache.begin(&url, now));
                cache.remember(url, i);
            }
        }
        assert!((0..5).all(|i| cache.get(&i.to_string()) == Some(&i)));
    }

    #[test]
    fn attempted_urls_back_off_and_slots_return_gradually() {
        let now = Instant::now();
        let mut cache = Cache::<()>::default();
        assert!(cache.begin("failed", now));
        assert!(!cache.eligible("failed", now));
        assert!(cache.eligible("failed", now + RETRY));
        for i in 1..ALLOWANCE {
            assert!(cache.begin(&i.to_string(), now + Duration::from_secs(1)));
        }
        assert!(!cache.begin("next", now + RETRY));
        assert!(cache.begin("next", now + WINDOW));
        assert!(!cache.begin("another", now + WINDOW));
    }
}
