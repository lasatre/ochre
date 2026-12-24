//! A thread's terminals (T3's `apps/server/src/terminal/Manager.ts`): several per thread, each
//! with a client-chosen id (`term-1`, `term-2`, …), and each keeping its history in
//! `<home>/logs/terminals` so a terminal opened again after a restart shows what it showed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use base64::Engine as _;
use ochre_core::ThreadId;
use ochre_terminal::{SpawnOptions, Terminal, TerminalError};

/// T3's default terminal id.
pub const DEFAULT_TERMINAL_ID: &str = "term-1";
/// T3's `DEFAULT_HISTORY_LINE_LIMIT` and history byte cap.
const HISTORY_LINES: usize = 5_000;
const HISTORY_BYTES: usize = 8 << 20;
/// How often changed histories are written; T3 debounces writes by 250 ms.
const SAVE_EVERY: Duration = Duration::from_millis(500);
/// T3's `T3CODE_TERMINAL_SHELL`: a shell to use instead of the platform default.
pub const SHELL_ENV: &str = "OCHRE_TERMINAL_SHELL";

type Key = (ThreadId, String);

/// Where and how a new shell starts.
pub(crate) struct NewShell {
    pub(crate) cwd: PathBuf,
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    /// Set on top of Ochre's environment (a project action's `T3CODE_*` variables).
    pub(crate) env: HashMap<String, String>,
    /// Runs this command and exits, instead of an interactive shell.
    pub(crate) command: Option<String>,
}

/// A shell that runs.
pub(crate) struct RunningShell {
    pub(crate) thread: ThreadId,
    pub(crate) pid: Option<u32>,
    /// It was started for one command and ends with it.
    pub(crate) one_command: bool,
}

struct Entry {
    terminal: Arc<Terminal>,
    one_command: bool,
    /// Output arrived since the history was last written.
    dirty: Arc<AtomicBool>,
}

pub(crate) struct Terminals {
    dir: PathBuf,
    live: Mutex<HashMap<Key, Entry>>,
    saver_started: AtomicBool,
}

impl Terminals {
    pub(crate) fn new(home: &Path) -> Arc<Terminals> {
        Arc::new(Terminals {
            dir: home.join("logs").join("terminals"),
            live: Mutex::new(HashMap::new()),
            saver_started: AtomicBool::new(false),
        })
    }

    fn live(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Entry>> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The live terminal, or a new shell that starts below the saved history. A shell that
    /// exited is replaced.
    pub(crate) fn open(
        self: &Arc<Self>,
        thread_id: &ThreadId,
        terminal_id: &str,
        shell: NewShell,
        waker: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Arc<Terminal>, TerminalError> {
        let NewShell {
            cwd,
            cols,
            rows,
            env,
            command,
        } = shell;
        self.start_saver();
        let key = (thread_id.clone(), terminal_id.to_owned());
        let mut env = env;
        env.insert(
            crate::port_scanner::AGENT_THREAD_ENV.to_owned(),
            thread_id.as_str().to_owned(),
        );
        let mut live = self.live();
        if let Some(entry) = live
            .get(&key)
            .filter(|e| e.terminal.exit_status().is_none())
        {
            return Ok(entry.terminal.clone());
        }
        let history =
            std::fs::read_to_string(self.history_path(thread_id, terminal_id)).unwrap_or_default();
        let dirty = Arc::new(AtomicBool::new(false));
        let mark = dirty.clone();
        let options = |shell: Option<String>| SpawnOptions {
            cwd: cwd.clone(),
            cols,
            rows,
            shell,
            history: history.clone(),
            env: env.clone(),
            command: command.clone(),
            ..Default::default()
        };
        let shell = std::env::var(SHELL_ENV)
            .ok()
            .filter(|s| !s.trim().is_empty());
        let waker: Arc<dyn Fn() + Send + Sync> = Arc::from(waker);
        let wake = move |waker: Arc<dyn Fn() + Send + Sync>, mark: Arc<AtomicBool>| {
            Box::new(move || {
                mark.store(true, Ordering::Relaxed);
                waker();
            }) as Box<dyn Fn() + Send + Sync>
        };
        // As T3, an override that cannot start falls back to the platform's shells.
        let terminal = match shell {
            Some(shell) => Terminal::spawn(SpawnOptions {
                waker: wake(waker.clone(), mark.clone()),
                ..options(Some(shell))
            })
            .or_else(|_| {
                Terminal::spawn(SpawnOptions {
                    waker: wake(waker.clone(), mark.clone()),
                    ..options(None)
                })
            }),
            None => Terminal::spawn(SpawnOptions {
                waker: wake(waker, mark),
                ..options(None)
            }),
        }?;
        let terminal = Arc::new(terminal);
        live.insert(
            key,
            Entry {
                terminal: terminal.clone(),
                one_command: command.is_some(),
                dirty,
            },
        );
        Ok(terminal)
    }

    pub(crate) fn get(&self, thread_id: &ThreadId, terminal_id: &str) -> Option<Arc<Terminal>> {
        self.live()
            .get(&(thread_id.clone(), terminal_id.to_owned()))
            .map(|e| e.terminal.clone())
    }

    /// Ends the shell and forgets its history (T3's close with `deleteHistory`).
    pub(crate) fn close(&self, thread_id: &ThreadId, terminal_id: &str) {
        if let Some(entry) = self
            .live()
            .remove(&(thread_id.clone(), terminal_id.to_owned()))
        {
            entry.terminal.kill();
        }
        let _ = std::fs::remove_file(self.history_path(thread_id, terminal_id));
    }

    /// Ends every shell of a thread. Their histories stay unless `forget`.
    pub(crate) fn close_thread(&self, thread_id: &ThreadId, forget: bool) {
        let closed: Vec<(String, Entry)> = {
            let mut live = self.live();
            let keys: Vec<Key> = live
                .keys()
                .filter(|(t, _)| t == thread_id)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| live.remove(&k).map(|e| (k.1, e)))
                .collect()
        };
        for (terminal_id, entry) in closed {
            if !forget {
                self.save(thread_id, &terminal_id, &entry);
            }
            entry.terminal.kill();
        }
        if forget {
            let prefix = format!("terminal_{}", b64(thread_id.as_str()));
            if let Ok(files) = std::fs::read_dir(&self.dir) {
                for file in files.flatten() {
                    let name = file.file_name().to_string_lossy().into_owned();
                    let stem = name.trim_end_matches(".log");
                    if stem == prefix || stem.starts_with(&format!("{prefix}_")) {
                        let _ = std::fs::remove_file(file.path());
                    }
                }
            }
        }
    }

    /// The running shells as roots of the port scanner: servers below one belong to its terminal.
    pub(crate) fn roots(&self) -> Vec<crate::port_scanner::Root> {
        self.live()
            .iter()
            .filter(|(_, e)| e.terminal.exit_status().is_none())
            .filter_map(|((thread_id, terminal_id), e)| {
                Some(crate::port_scanner::Root {
                    pid: e.terminal.pid()?,
                    owner: crate::port_scanner::Owner::Terminal(
                        crate::port_scanner::TerminalOwner {
                            thread_id: thread_id.clone(),
                            terminal_id: terminal_id.clone(),
                        },
                    ),
                })
            })
            .collect()
    }

    /// The shells that have not exited, in the order of their threads and names.
    pub(crate) fn running(&self) -> Vec<RunningShell> {
        let live = self.live();
        let mut running: Vec<_> = live
            .iter()
            .filter(|(_, e)| e.terminal.exit_status().is_none())
            .collect();
        running.sort_by_key(|(key, _)| *key);
        running
            .into_iter()
            .map(|((thread, _), e)| RunningShell {
                thread: thread.clone(),
                pid: e.terminal.pid(),
                one_command: e.one_command,
            })
            .collect()
    }

    /// The live terminals of a thread, by id.
    pub(crate) fn ids(&self, thread_id: &ThreadId) -> Vec<String> {
        let mut ids: Vec<String> = self
            .live()
            .keys()
            .filter(|(t, _)| t == thread_id)
            .map(|(_, id)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// T3's log name: `terminal_<base64url(thread)>.log` for the default terminal, with
    /// `_<base64url(terminal)>` for the others.
    pub(crate) fn history_path(&self, thread_id: &ThreadId, terminal_id: &str) -> PathBuf {
        let thread = b64(thread_id.as_str());
        let name = if terminal_id == DEFAULT_TERMINAL_ID {
            format!("terminal_{thread}.log")
        } else {
            format!("terminal_{thread}_{}.log", b64(terminal_id))
        };
        self.dir.join(name)
    }

    fn save(&self, thread_id: &ThreadId, terminal_id: &str, entry: &Entry) {
        entry.dirty.store(false, Ordering::Relaxed);
        let text = entry.terminal.history_text(HISTORY_LINES, HISTORY_BYTES);
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let path = self.history_path(thread_id, terminal_id);
        let tmp = path.with_extension("log.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(tmp, path);
        }
    }

    /// Writes every history that changed.
    pub(crate) fn save_changed(&self) {
        let changed: Vec<(Key, Arc<Terminal>, Arc<AtomicBool>)> = self
            .live()
            .iter()
            .filter(|(_, e)| e.dirty.load(Ordering::Relaxed))
            .map(|(k, e)| (k.clone(), e.terminal.clone(), e.dirty.clone()))
            .collect();
        for ((thread_id, terminal_id), terminal, dirty) in changed {
            let entry = Entry {
                terminal,
                one_command: false,
                dirty,
            };
            self.save(&thread_id, &terminal_id, &entry);
        }
    }

    fn start_saver(self: &Arc<Self>) {
        if self.saver_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let weak: Weak<Terminals> = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("ochre-terminal-history".into())
            .spawn(move || {
                while let Some(terminals) = weak.upgrade() {
                    terminals.save_changed();
                    drop(terminals);
                    std::thread::sleep(SAVE_EVERY);
                }
            });
    }
}

impl Drop for Terminals {
    fn drop(&mut self) {
        self.save_changed();
    }
}

fn b64(text: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_names_follow_t3() {
        let dir = tempfile::tempdir().expect("dir");
        let terminals = Terminals::new(dir.path());
        let thread = ThreadId::from("thread-1");
        let one = terminals.history_path(&thread, "term-1");
        let two = terminals.history_path(&thread, "term-2");
        assert_eq!(
            one.file_name().and_then(|n| n.to_str()),
            Some("terminal_dGhyZWFkLTE.log")
        );
        assert_eq!(
            two.file_name().and_then(|n| n.to_str()),
            Some("terminal_dGhyZWFkLTE_dGVybS0y.log")
        );
        assert!(one.starts_with(dir.path().join("logs").join("terminals")));
    }
}
