//! The microphone priority list (T3's `microphoneOrder.ts`): voice input uses the first
//! connected microphone in it, System default always counts as connected.

use serde::{Deserialize, Serialize};

/// A microphone the system reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Microphone {
    pub id: String,
    pub label: String,
}

/// One row of the priority list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Entry {
    Default,
    Device {
        #[serde(rename = "deviceId")]
        device_id: String,
        label: String,
    },
}

pub fn key(entry: &Entry) -> String {
    match entry {
        Entry::Default => "default".into(),
        Entry::Device { device_id, .. } => format!("device:{device_id}"),
    }
}

/// The saved order with exactly one System default row (appended last when missing).
pub fn order(saved: &[Entry]) -> Vec<Entry> {
    let mut seen = std::collections::HashSet::new();
    let mut order: Vec<Entry> = saved
        .iter()
        .filter(|entry| seen.insert(key(entry)))
        .cloned()
        .collect();
    if !seen.contains("default") {
        order.push(Entry::Default);
    }
    order
}

/// Adds devices seen for the first time directly below System default, and refreshes labels.
pub fn remember(order: &[Entry], devices: &[Microphone]) -> Vec<Entry> {
    let mut next = order.to_vec();
    let mut insert_at = next
        .iter()
        .position(|e| *e == Entry::Default)
        .map_or(0, |i| i + 1);
    for device in devices {
        if device.label.is_empty() {
            continue;
        }
        let entry = Entry::Device {
            device_id: device.id.clone(),
            label: device.label.clone(),
        };
        match next
            .iter()
            .position(|e| matches!(e, Entry::Device { device_id, .. } if *device_id == device.id))
        {
            Some(at) => next[at] = entry,
            None => {
                next.insert(insert_at.min(next.len()), entry);
                insert_at += 1;
            }
        }
    }
    next
}

/// The first entry that is connected right now.
pub fn preferred(order: &[Entry], devices: &[Microphone]) -> Entry {
    order
        .iter()
        .find(|entry| match entry {
            Entry::Default => true,
            Entry::Device { device_id, .. } => devices.iter().any(|d| d.id == *device_id),
        })
        .cloned()
        .unwrap_or(Entry::Default)
}

/// The device id to record from, `None` for System default.
pub fn preferred_id(order: &[Entry], devices: &[Microphone]) -> Option<String> {
    match preferred(order, devices) {
        Entry::Default => None,
        Entry::Device { device_id, .. } => Some(device_id),
    }
}

/// Moves a row by `steps` places (negative is up).
pub fn move_entry(order: &[Entry], row: &str, steps: isize) -> Vec<Entry> {
    let Some(from) = order.iter().position(|e| key(e) == row) else {
        return order.to_vec();
    };
    let to = (from as isize + steps).clamp(0, order.len() as isize - 1) as usize;
    if from == to {
        return order.to_vec();
    }
    let mut next = order.to_vec();
    let entry = next.remove(from);
    next.insert(to, entry);
    next
}

/// Moves an entry to the top, adding it when it is not listed yet.
pub fn prefer(order: &[Entry], entry: Entry) -> Vec<Entry> {
    let row = key(&entry);
    let existing = order
        .iter()
        .find(|e| key(e) == row)
        .cloned()
        .unwrap_or(entry);
    std::iter::once(existing)
        .chain(order.iter().filter(|e| key(e) != row).cloned())
        .collect()
}

/// Removes a named microphone. System default stays.
pub fn forget(order: &[Entry], row: &str) -> Vec<Entry> {
    if row == "default" {
        return order.to_vec();
    }
    order.iter().filter(|e| key(e) != row).cloned().collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn device(id: &str) -> Entry {
        Entry::Device {
            device_id: id.into(),
            label: id.to_uppercase(),
        }
    }

    fn mic(id: &str) -> Microphone {
        Microphone {
            id: id.into(),
            label: id.to_uppercase(),
        }
    }

    fn keys(order: &[Entry]) -> Vec<String> {
        order.iter().map(key).collect()
    }

    #[test]
    fn an_empty_order_is_system_default() {
        assert_eq!(order(&[]), vec![Entry::Default]);
    }

    #[test]
    fn duplicates_go_and_default_is_added_last() {
        let saved = [device("a"), device("a"), device("b")];
        assert_eq!(keys(&order(&saved)), ["device:a", "device:b", "default"]);
        let with_default = [device("a"), Entry::Default, Entry::Default];
        assert_eq!(keys(&order(&with_default)), ["device:a", "default"]);
    }

    #[test]
    fn new_devices_land_below_default() {
        let current = [device("a"), Entry::Default, device("b")];
        let next = remember(&current, &[mic("c"), mic("d"), mic("a")]);
        assert_eq!(
            keys(&next),
            ["device:a", "default", "device:c", "device:d", "device:b"]
        );
    }

    #[test]
    fn labels_refresh_and_unlabelled_devices_wait() {
        let current = [
            Entry::Default,
            Entry::Device {
                device_id: "a".into(),
                label: "old".into(),
            },
        ];
        let next = remember(
            &current,
            &[
                Microphone {
                    id: "a".into(),
                    label: "New name".into(),
                },
                Microphone {
                    id: "z".into(),
                    label: String::new(),
                },
            ],
        );
        assert_eq!(
            next[1],
            Entry::Device {
                device_id: "a".into(),
                label: "New name".into()
            }
        );
        assert_eq!(next.len(), 2);
    }

    #[test]
    fn the_first_connected_entry_wins() {
        let list = [device("gone"), device("usb"), Entry::Default];
        assert_eq!(preferred(&list, &[mic("usb")]), device("usb"));
        assert_eq!(preferred_id(&list, &[mic("usb")]).as_deref(), Some("usb"));
    }

    #[test]
    fn unplugged_falls_back_to_system_default() {
        let list = [device("gone"), Entry::Default];
        assert_eq!(preferred(&list, &[mic("other")]), Entry::Default);
        assert_eq!(preferred_id(&list, &[]), None);
    }

    #[test]
    fn rows_move_and_clamp() {
        let list = [device("a"), device("b"), Entry::Default];
        assert_eq!(
            keys(&move_entry(&list, "device:b", -1)),
            ["device:b", "device:a", "default"]
        );
        assert_eq!(
            keys(&move_entry(&list, "device:b", -9)),
            ["device:b", "device:a", "default"]
        );
        assert_eq!(keys(&move_entry(&list, "default", 3)), keys(&list));
        assert_eq!(keys(&move_entry(&list, "device:zzz", 1)), keys(&list));
    }

    #[test]
    fn preferring_puts_it_first_once() {
        let list = [device("a"), Entry::Default];
        assert_eq!(
            keys(&prefer(&list, Entry::Default)),
            ["default", "device:a"]
        );
        assert_eq!(
            keys(&prefer(&list, device("n"))),
            ["device:n", "device:a", "default"]
        );
    }

    #[test]
    fn forgetting_keeps_default() {
        let list = [device("a"), Entry::Default];
        assert_eq!(keys(&forget(&list, "default")), ["device:a", "default"]);
        assert_eq!(keys(&forget(&list, "device:a")), ["default"]);
    }

    #[test]
    fn saved_form_is_t3s() {
        let json = serde_json::to_string(&[Entry::Default, device("a")]).unwrap();
        assert_eq!(
            json,
            r#"[{"kind":"default"},{"kind":"device","deviceId":"a","label":"A"}]"#
        );
    }
}
