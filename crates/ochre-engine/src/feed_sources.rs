//! What a client can watch with `topic_subscribe`: samplers that cost something and so run only
//! while someone looks (ADR-033). Each topic starts its sampler with the first watcher and stops
//! it with the last, and says what it read as one JSON value; the host sends it when it changed.

use super::Ochre;
use ochre_wire::{host_resources, port_scanner, process_monitor};
use std::any::Any;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

type Held = Arc<Mutex<Option<Box<dyn Any + Send>>>>;

fn hold(slot: &Held, guard: Option<Box<dyn Any + Send>>) {
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = guard;
}

fn hashed(parts: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    parts.hash(&mut hasher);
    hasher.finish()
}

fn json<T: serde::Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

impl Ochre {
    pub(super) fn register_feeds(&self) {
        let feeds = &self.inner.feeds;

        let monitor = self.inner.process_monitor.clone();
        let slot = Held::default();
        let (on, off) = (slot.clone(), slot);
        let (starts, reads) = (monitor.clone(), monitor.clone());
        feeds.register_source(
            process_monitor::TOPIC,
            move || hold(&on, Some(Box::new(starts.subscribe()))),
            move || hold(&off, None),
            None,
            move || {
                let health = monitor.health();
                hashed((monitor.seq(), health.status.word(), health.restarts))
            },
            move || {
                json(&process_monitor::Feed {
                    seq: reads.seq(),
                    snapshot: reads.latest().map(|s| (*s).clone()),
                    health: reads.health(),
                })
            },
        );

        let host = self.inner.host_resources.clone();
        let slot = Held::default();
        let (on, off) = (slot.clone(), slot);
        let (starts, reads) = (host.clone(), host.clone());
        let weak = Arc::downgrade(&self.inner);
        feeds.register_source(
            host_resources::TOPIC,
            move || {
                if let Some(inner) = weak.upgrade() {
                    // Tells the sampler which volumes to grade.
                    let _ = Ochre { inner }.host_resources();
                }
                hold(&on, Some(Box::new(starts.subscribe())));
            },
            move || hold(&off, None),
            Some(host.changed()),
            move || hashed((host.seq(), host.pressure_seq())),
            move || {
                json(&host_resources::Feed {
                    seq: reads.seq(),
                    pressure_seq: reads.pressure_seq(),
                    reading: reads.latest().map(|r| (*r).clone()),
                })
            },
        );

        let scanner = self.inner.port_scanner.clone();
        let slot = Held::default();
        let (on, off) = (slot.clone(), slot);
        let (starts, reads) = (scanner.clone(), scanner.clone());
        feeds.register_source(
            port_scanner::TOPIC,
            move || hold(&on, Some(Box::new(starts.retain()))),
            move || hold(&off, None),
            Some(scanner.changed()),
            move || scanner.seq(),
            move || {
                json(&port_scanner::Feed {
                    seq: reads.seq(),
                    servers: (*reads.latest()).clone(),
                })
            },
        );

        let changed = crate::feeds::Changed::default();
        let tell = changed.clone();
        self.inner.preview.on_change(move || tell.notify_waiters());
        let (versioned, read) = (Arc::downgrade(&self.inner), Arc::downgrade(&self.inner));
        feeds.register_source(
            ochre_wire::preview::TOPIC,
            || {},
            || {},
            Some(changed),
            move || {
                versioned
                    .upgrade()
                    .map_or(0, |inner| Ochre { inner }.preview_revision())
            },
            move || {
                read.upgrade().map_or(serde_json::Value::Null, |inner| {
                    json(&Ochre { inner }.preview_view())
                })
            },
        );
    }
}
