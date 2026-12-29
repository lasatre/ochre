//! Topics a client can subscribe to over the wire, each backed by something that costs while
//! anyone watches (a poller, a sampler). The first subscriber starts it and the last one to go
//! stops it; a [`Guard`] is one subscription and releases it when dropped.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Told by a topic's owner after each new version.
pub type Changed = Arc<tokio::sync::Notify>;

type Hook = Arc<dyn Fn() + Send + Sync>;

struct Topic {
    watchers: usize,
    start: Hook,
    stop: Hook,
    source: Option<Source>,
}

/// What a topic says while watched: `version` is cheap and moves when `read` would answer
/// something new, so a pump asks `read` only then. One without `changed` has to be asked again and
/// again.
#[derive(Clone)]
pub struct Source {
    pub changed: Option<Changed>,
    pub version: Arc<dyn Fn() -> u64 + Send + Sync>,
    pub read: Arc<dyn Fn() -> serde_json::Value + Send + Sync>,
}

#[derive(Clone, Default)]
pub struct Feeds {
    topics: Arc<Mutex<HashMap<String, Topic>>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct UnknownTopic(pub String);

/// One subscription to a topic.
pub struct Guard {
    feeds: Feeds,
    topic: String,
}

impl Feeds {
    /// Offers `topic`; `start` runs when the first watcher arrives and `stop` when the last
    /// leaves. A topic registered again keeps its watchers and takes the new hooks.
    pub fn register(
        &self,
        topic: &str,
        start: impl Fn() + Send + Sync + 'static,
        stop: impl Fn() + Send + Sync + 'static,
    ) {
        self.register_with(topic, start, stop, None);
    }

    /// [`Self::register`] for a topic whose data is sent to the watching sockets.
    pub fn register_source(
        &self,
        topic: &str,
        start: impl Fn() + Send + Sync + 'static,
        stop: impl Fn() + Send + Sync + 'static,
        changed: Option<Changed>,
        version: impl Fn() -> u64 + Send + Sync + 'static,
        read: impl Fn() -> serde_json::Value + Send + Sync + 'static,
    ) {
        let source = Source {
            changed,
            version: Arc::new(version),
            read: Arc::new(read),
        };
        self.register_with(topic, start, stop, Some(source));
    }

    fn register_with(
        &self,
        topic: &str,
        start: impl Fn() + Send + Sync + 'static,
        stop: impl Fn() + Send + Sync + 'static,
        source: Option<Source>,
    ) {
        let mut topics = self.topics.lock().unwrap_or_else(|e| e.into_inner());
        let watchers = topics.get(topic).map_or(0, |t| t.watchers);
        topics.insert(
            topic.to_owned(),
            Topic {
                watchers,
                start: Arc::new(start),
                stop: Arc::new(stop),
                source,
            },
        );
    }

    pub fn source(&self, topic: &str) -> Option<Source> {
        self.topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(topic)
            .and_then(|t| t.source.clone())
    }

    pub fn is_offered(&self, topic: &str) -> bool {
        self.topics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(topic)
    }

    pub fn acquire(&self, topic: &str) -> Result<Guard, UnknownTopic> {
        let start = {
            let mut topics = self.topics.lock().unwrap_or_else(|e| e.into_inner());
            let entry = topics
                .get_mut(topic)
                .ok_or_else(|| UnknownTopic(topic.to_owned()))?;
            entry.watchers += 1;
            (entry.watchers == 1).then(|| entry.start.clone())
        };
        if let Some(start) = start {
            start();
        }
        Ok(Guard {
            feeds: self.clone(),
            topic: topic.to_owned(),
        })
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let stop = {
            let mut topics = self.feeds.topics.lock().unwrap_or_else(|e| e.into_inner());
            topics.get_mut(&self.topic).and_then(|entry| {
                entry.watchers = entry.watchers.saturating_sub(1);
                (entry.watchers == 0).then(|| entry.stop.clone())
            })
        };
        if let Some(stop) = stop {
            stop();
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn counted() -> (Feeds, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let (starts, stops) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let feeds = Feeds::default();
        let (a, b) = (starts.clone(), stops.clone());
        feeds.register(
            "load",
            move || {
                a.fetch_add(1, Ordering::SeqCst);
            },
            move || {
                b.fetch_add(1, Ordering::SeqCst);
            },
        );
        (feeds, starts, stops)
    }

    #[test]
    fn the_first_watcher_starts_it_and_the_last_stops_it() {
        let (feeds, starts, stops) = counted();
        let one = feeds.acquire("load").unwrap();
        let two = feeds.acquire("load").unwrap();
        assert_eq!(
            (starts.load(Ordering::SeqCst), stops.load(Ordering::SeqCst)),
            (1, 0)
        );
        drop(one);
        assert_eq!(stops.load(Ordering::SeqCst), 0);
        drop(two);
        assert_eq!(
            (starts.load(Ordering::SeqCst), stops.load(Ordering::SeqCst)),
            (1, 1)
        );
        drop(feeds.acquire("load").unwrap());
        assert_eq!(
            (starts.load(Ordering::SeqCst), stops.load(Ordering::SeqCst)),
            (2, 2)
        );
    }

    #[test]
    fn an_unknown_topic_is_refused() {
        let (feeds, ..) = counted();
        assert_eq!(
            feeds.acquire("nope").err(),
            Some(UnknownTopic("nope".into()))
        );
    }
}
