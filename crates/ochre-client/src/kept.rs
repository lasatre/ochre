//! What this computer keeps of a paired machine for when it is away: [`crate::cache`]'s records,
//! a file each in the machine's folder, sealed for this user as its token is. They hold what the
//! machine's threads say, so they go when the machine refuses this computer or is removed.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;

use crate::cache::{Keeper, Kept, Records, tag};
use crate::machines::{Machine, MachineKey, Machines};
use crate::{Client, ClientUpdate, ConnectionState};

/// A change is written this long after it happened, with what followed it.
const SETTLE: Duration = Duration::from_secs(3);
/// The first copy comes sooner: the computer may be on its way to bed.
const FIRST: Duration = Duration::from_millis(500);
/// Writing takes at most about this part of the time.
const DUTY: u32 = 40;

fn folder(machines: &Machines, key: &MachineKey) -> PathBuf {
    machines.folder(key).join("offline")
}

/// A record's name can hold what a file name cannot.
fn file_name(record: &str) -> String {
    let hex: String = record.bytes().map(|b| format!("{b:02x}")).collect();
    format!("{hex}.bin")
}

fn record_name(file: &str) -> Option<String> {
    let hex = file.strip_suffix(".bin")?;
    let bytes: Option<Vec<u8>> = (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok())
        .collect();
    String::from_utf8(bytes?).ok()
}

/// A record in another's place, or another machine's, does not open.
fn purpose(key: &MachineKey, record: &str) -> String {
    format!("ochre machine copy {key} {record}")
}

impl Machines {
    /// What was kept of the machine when it was last here. Reads files: not for a window's thread.
    pub fn kept(&self, machine: &Machine, build: &str) -> Option<Kept> {
        let mut records = BTreeMap::new();
        for entry in std::fs::read_dir(folder(self, &machine.key)).ok()? {
            let entry = entry.ok()?;
            let Some(record) = entry.file_name().to_str().and_then(record_name) else {
                continue;
            };
            let sealed = std::fs::read(entry.path()).ok()?;
            let text = ochre_os::private::unseal(&sealed, &purpose(&machine.key, &record))
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok());
            // One that does not open is as good as missing.
            if let Some(text) = text {
                records.insert(record, text);
            }
        }
        Kept::read(&tag(build), &machine.home_id, &records)
    }

    /// Fills `client` with what was kept of the machine, and writes down what it holds from now
    /// on, when it last answered and what it calls itself.
    pub fn follow(
        &self,
        machine: &Machine,
        client: &Client,
        kept: Option<Kept>,
        build: &str,
        runtime: &tokio::runtime::Handle,
    ) {
        let keeper = Keeper::new(tag(build), kept.as_ref());
        if let Some(kept) = kept {
            client.restore(kept);
        }
        let follower = Follower {
            machines: self.clone(),
            key: machine.key.clone(),
            client: client.clone(),
        };
        runtime.spawn(follower.run(keeper));
    }

    /// False when the machine is no longer in the list, whose folder must not come back.
    fn write_copy(&self, key: &MachineKey, records: &Records) -> io::Result<bool> {
        let _changing = self.lock();
        if !self.list()?.iter().any(|m| m.key == *key) {
            return Ok(false);
        }
        let folder = folder(self, key);
        std::fs::create_dir_all(&folder)?;
        ochre_os::private::owner_only(&folder, 0o700);
        for (record, text) in &records.put {
            let sealed = ochre_os::private::seal(text.as_bytes(), &purpose(key, record))?;
            crate::machines::replace(&folder.join(file_name(record)), &sealed)?;
        }
        let keep: BTreeSet<String> = records.keep.iter().map(|r| file_name(r)).collect();
        for entry in std::fs::read_dir(&folder)?.flatten() {
            if !entry.file_name().to_str().is_some_and(|f| keep.contains(f)) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Ok(true)
    }

    fn drop_copy(&self, key: &MachineKey) {
        let _changing = self.lock();
        let _ = std::fs::remove_dir_all(folder(self, key));
    }
}

struct Follower {
    machines: Machines,
    key: MachineKey,
    client: Client,
}

impl Follower {
    async fn run(self, mut keeper: Keeper) {
        let mut updates = self.client.listen();
        let mut link = self.client.watch_connection();
        let mut hello = self.client.watch_hello();
        let mut rest = FIRST;
        loop {
            let state = link.borrow_and_update().clone();
            match state {
                ConnectionState::Connected => self.seen().await,
                ConnectionState::Refused(_) => {
                    // This computer may no longer see any of it.
                    self.client.forget();
                    let (machines, key) = (self.machines.clone(), self.key.clone());
                    let _ = tokio::task::spawn_blocking(move || machines.drop_copy(&key)).await;
                    keeper.start_over();
                    if !self.listed().await {
                        return;
                    }
                }
                _ => {}
            }
            // Until the link changes: write what changes.
            loop {
                tokio::select! {
                    changed = link.changed() => match changed {
                        Ok(()) => break,
                        Err(_) => return,
                    },
                    // The link is up a moment before the machine says what it is.
                    Ok(()) = hello.changed() => {
                        self.seen().await;
                        continue;
                    }
                    update = updates.recv() => match update {
                        Ok(
                            ClientUpdate::Committed(_)
                            | ClientUpdate::Summaries(_)
                            | ClientUpdate::Resync
                            | ClientUpdate::Slices
                            | ClientUpdate::Reread(_),
                        )
                        | Err(RecvError::Lagged(_)) => {}
                        Ok(_) => continue,
                        Err(RecvError::Closed) => return,
                    },
                }
                tokio::time::sleep(rest).await;
                // What piled up meanwhile is in this write too.
                updates = updates.resubscribe();
                let began = ochre_core::time::Instant::now();
                if !self.write(&mut keeper).await {
                    return;
                }
                rest = SETTLE.max(began.elapsed() * DUTY);
            }
        }
    }

    /// False when the machine was removed.
    async fn write(&self, keeper: &mut Keeper) -> bool {
        // None while the link is down, also when it went down during the pause.
        let Some(records) = keeper.records(&self.client, ochre_core::time::now_millis()) else {
            return true;
        };
        let (machines, key) = (self.machines.clone(), self.key.clone());
        let written =
            tokio::task::spawn_blocking(move || machines.write_copy(&key, &records)).await;
        // A full disk costs the copy only.
        !matches!(written, Ok(Ok(false)))
    }

    async fn seen(&self) {
        let about = self.client.about();
        let (machines, key) = (self.machines.clone(), self.key.clone());
        let _ = tokio::task::spawn_blocking(move || {
            machines.seen(&key, about.as_ref(), ochre_core::time::now_millis())
        })
        .await;
    }

    async fn listed(&self) -> bool {
        let (machines, key) = (self.machines.clone(), self.key.clone());
        let listed = move || {
            let list = machines.list();
            list.map_or(true, |list| list.iter().any(|m| m.key == key))
        };
        tokio::task::spawn_blocking(listed).await.unwrap_or(false)
    }
}
