//! The environment of the user's login shell (T3's `DesktopShellEnvironment` and `fixPath`).
//!
//! A program started from the desktop does not read the shell's profile, so `claude` or `node`
//! from nvm, mise or `~/.local/bin` is not on its PATH. [`start`] applies what the last run found,
//! then asks the shell in the background and puts the answer into this process's environment, where
//! every program Ochre starts gets it. Linux only; elsewhere nothing happens and [`wait`] returns.

use std::path::Path;
use std::time::Duration;

/// Applies the cached environment and asks the login shell again in the background. Later calls do
/// nothing. `OCHRE_SHELL_ENV=0` turns it off. `changed` runs after an answer that changed
/// something, on the background thread.
pub fn start(home: &Path, changed: impl Fn() + Send + 'static) {
    #[cfg(target_os = "linux")]
    linux::start(home, Box::new(changed));
    #[cfg(not(target_os = "linux"))]
    let _ = (home, changed);
}

/// Whether programs can be looked for: the shell answered, a cached answer is in place, or
/// nothing was asked.
pub fn is_ready() -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::is_ready()
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

/// Blocks until [`is_ready`], at most `limit`.
pub fn wait(limit: Duration) {
    #[cfg(target_os = "linux")]
    linux::wait(limit);
    #[cfg(not(target_os = "linux"))]
    let _ = limit;
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::BTreeMap;
    use std::ffi::{CStr, CString, OsString, c_char};
    use std::io::Read;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::sync::atomic::{AtomicPtr, Ordering};
    use std::sync::{Condvar, Mutex, Once};
    use std::time::{Duration, Instant};

    /// How long the user's shell gets at start. A profile can be slow only while the machine
    /// boots; the shells tried after it get [`NEXT_SHELL`].
    const FIRST_SHELL: Duration = Duration::from_secs(20);
    const NEXT_SHELL: Duration = Duration::from_secs(5);
    /// Retries hold nothing up, so they outlast pyenv's wait of a minute for its lock.
    const RETRY_SHELL: Duration = Duration::from_secs(120);
    const RETRY_DELAY: Duration = Duration::from_secs(30);
    const RETRIES: usize = 10;
    const MAX_OUTPUT: usize = 1024 * 1024;

    /// Taken from the shell even when this process has its own value. mise's record of the PATH
    /// entries it added travels with the PATH, or `mise x` rebuilds it into a wrapper that calls
    /// itself.
    const SHELL_WINS: [&str; 5] = [
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_DESKTOP",
        "XDG_SESSION_TYPE",
        "__MISE_DIFF",
    ];
    /// Taken from the shell when this process has none.
    const FILLED_IN: [&str; 18] = [
        "SSH_AUTH_SOCK",
        "DISPLAY",
        "HOMEBREW_PREFIX",
        "HOMEBREW_CELLAR",
        "HOMEBREW_REPOSITORY",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_RUNTIME_DIR",
        "WAYLAND_DISPLAY",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "NODE_EXTRA_CA_CERTS",
        "JAVA_HOME",
        "PNPM_HOME",
        "AZURE_CONFIG_DIR",
        "GH_CONFIG_DIR",
        "GLAB_CONFIG_DIR",
        "FNM_MULTISHELL_PATH",
    ];
    /// Both or neither: a profile's `ANDROID_HOME` must not shadow an inherited
    /// `ANDROID_SDK_ROOT`.
    const ANDROID: [&str; 2] = ["ANDROID_HOME", "ANDROID_SDK_ROOT"];
    /// Kept for the next start. The rest (agent sockets, displays) belongs to one session.
    const CACHED: [&str; 10] = [
        "PATH",
        "__MISE_DIFF",
        "HOMEBREW_PREFIX",
        "HOMEBREW_CELLAR",
        "HOMEBREW_REPOSITORY",
        "JAVA_HOME",
        "PNPM_HOME",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "NODE_EXTRA_CA_CERTS",
    ];

    type Env = BTreeMap<OsString, OsString>;

    static READY: Mutex<bool> = Mutex::new(true);
    static BECAME_READY: Condvar = Condvar::new();

    fn set_ready(ready: bool) {
        *READY.lock().unwrap_or_else(|e| e.into_inner()) = ready;
        BECAME_READY.notify_all();
    }

    pub fn is_ready() -> bool {
        *READY.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn wait(limit: Duration) {
        let ready = READY.lock().unwrap_or_else(|e| e.into_inner());
        let _ = BECAME_READY.wait_timeout_while(ready, limit, |ready| !*ready);
    }

    pub fn start(home: &Path, changed: Box<dyn Fn() + Send>) {
        static STARTED: Once = Once::new();
        if std::env::var_os("OCHRE_SHELL_ENV").is_some_and(|v| v == "0") {
            return;
        }
        let cache = home.join("shell-environment.json");
        STARTED.call_once(move || {
            let mut inherited: Env = std::env::vars_os().collect();
            fill_account(&mut inherited);
            let key = cache_key(&inherited);
            let cached = read_cache(&cache, &key);
            let mut now = inherited.clone();
            if let Some(cached) = &cached {
                apply_cached(&mut now, cached);
            }
            replace_environment(&now);
            set_ready(cached.is_some());
            let spawned = std::thread::Builder::new()
                .name("shell-env".into())
                .spawn(move || ask(&inherited, now, &cache, &key, &*changed));
            if spawned.is_err() {
                set_ready(true);
            }
        });
    }

    /// Asks the shells until the user's own answers, and puts each better answer in place.
    fn ask(inherited: &Env, mut now: Env, cache: &Path, key: &str, changed: &dyn Fn()) {
        let shells = shells(inherited);
        // Only a fallback answered so far: it adds to what the last run knew, never replaces it.
        let trusted = is_ready();
        for attempt in 0..=RETRIES {
            if attempt > 0 {
                std::thread::sleep(RETRY_DELAY);
            }
            let limits = if attempt == 0 {
                (FIRST_SHELL, NEXT_SHELL)
            } else {
                (RETRY_SHELL, RETRY_SHELL)
            };
            let found = discover(&shells, inherited, limits);
            let own_shell = found.as_ref().is_some_and(|f| f.own_shell);
            let next = match &found {
                Some(found) if own_shell || !trusted => Some(merged(inherited, &found.values)),
                None if !trusted => Some(without_answer(inherited)),
                _ => None,
            };
            if let Some(next) = next
                && next != now
            {
                replace_environment(&next);
                now = next;
                set_ready(true);
                changed();
            }
            set_ready(true);
            if own_shell {
                write_cache(cache, key, &now);
                return;
            }
        }
    }

    /// `HOME` and `SHELL` from the account when a service manager left them out.
    fn fill_account(env: &mut Env) {
        let missing = |env: &Env, name: &str| text(env, name).is_none();
        if missing(env, "HOME")
            && let Some(home) = std::env::home_dir().filter(|h| h.is_absolute())
        {
            env.insert("HOME".into(), home.into());
        }
        if missing(env, "SHELL")
            && let Some(shell) = account_shell()
        {
            env.insert("SHELL".into(), shell.into());
        }
    }

    fn text<'a>(env: &'a Env, name: &str) -> Option<&'a str> {
        env.get(std::ffi::OsStr::new(name))?
            .to_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
    }

    /// The account's shell; none for a service account's `nologin` or `false`.
    fn account_shell() -> Option<String> {
        let mut buffer = vec![0 as c_char; 16 * 1024];
        let mut found = std::ptr::null_mut();
        // SAFETY: an all-zero `passwd` is valid (integers and null pointers).
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        // SAFETY: every pointer is to a live local of the size given.
        let status = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        };
        if status != 0 || found.is_null() || entry.pw_shell.is_null() {
            return None;
        }
        // SAFETY: on success `pw_shell` is a NUL-ended string inside `buffer`, still alive here.
        let shell = unsafe { CStr::from_ptr(entry.pw_shell) }.to_str().ok()?;
        let name = shell.rsplit('/').next().unwrap_or(shell);
        (!shell.is_empty() && name != "nologin" && name != "false").then(|| shell.to_owned())
    }

    struct Shells {
        /// `SHELL`, the account's shell, then bash.
        all: Vec<String>,
        /// How many of them are the user's choice.
        own: usize,
    }

    fn shells(env: &Env) -> Shells {
        let mut all: Vec<String> = Vec::new();
        let choices = [text(env, "SHELL").map(str::to_owned), account_shell()];
        for shell in choices.into_iter().flatten() {
            if !all.contains(&shell) {
                all.push(shell);
            }
        }
        let own = all.len();
        if !all.iter().any(|s| s == "/bin/bash") {
            all.push("/bin/bash".into());
        }
        // With no choice known, bash's answer is as good as it gets.
        let own = if own == 0 { all.len() } else { own };
        Shells { all, own }
    }

    struct Found {
        values: BTreeMap<String, String>,
        own_shell: bool,
    }

    fn discover(shells: &Shells, env: &Env, limits: (Duration, Duration)) -> Option<Found> {
        let mut limit = limits.0;
        for (at, shell) in shells.all.iter().enumerate() {
            match read_shell(shell, env, limit) {
                Ok(values) if values.contains_key("PATH") => {
                    return Some(Found {
                        values,
                        own_shell: at < shells.own,
                    });
                }
                Ok(_) => eprintln!("ochre: the login shell {shell} printed no PATH"),
                Err(e) => {
                    eprintln!(
                        "ochre: could not read the environment of the login shell {shell}: {e}"
                    );
                }
            }
            limit = limits.1;
        }
        None
    }

    fn names() -> impl Iterator<Item = &'static str> {
        std::iter::once("PATH")
            .chain(SHELL_WINS)
            .chain(FILLED_IN)
            .chain(ANDROID)
    }

    fn start_mark(name: &str) -> String {
        format!("__OCHRE_ENV_{name}_START__")
    }

    fn end_mark(name: &str) -> String {
        format!("__OCHRE_ENV_{name}_END__")
    }

    /// What the shell runs: each value from `printenv` between two marker lines, so text a profile
    /// prints does not matter. `printenv` also writes a list (fish's PATH) as it is exported.
    fn capture_command(shell: &str) -> String {
        let shell = shell.rsplit('/').next().unwrap_or(shell);
        let nu = shell == "nu";
        let mut out = String::new();
        if matches!(shell, "bash" | "zsh" | "sh" | "ksh" | "ksh93") {
            // A DEBUG trap that echoes every command would print the markers too.
            out.push_str("(trap - DEBUG) 2>/dev/null && trap - DEBUG; ");
        }
        for name in names() {
            let (start, end) = (start_mark(name), end_mark(name));
            if nu {
                let value = if name == "PATH" {
                    "($env.PATH? | default [] | each {|p| $p | path expand --no-symlink } | str join (char esep))".to_owned()
                } else {
                    format!("($env.{name}? | default '')")
                };
                out.push_str(&format!("print '{start}'; print {value}; print '{end}'; "));
            } else {
                // By its full path: the profile may have broken the PATH.
                let or = if shell == "fish" { "; or" } else { " ||" };
                out.push_str(&format!(
                    "printf '%s\\n' '{start}'; /usr/bin/printenv {name}{or} command printenv {name} 2>/dev/null{or} true; printf '%s\\n' '{end}'; "
                ));
            }
        }
        out
    }

    fn values_of(output: &str) -> BTreeMap<String, String> {
        names()
            .filter_map(|name| {
                let from = output.find(&start_mark(name))? + start_mark(name).len();
                let rest = &output[from..];
                let end = end_mark(name);
                // The end marker counts only as a line of its own.
                let at = rest.match_indices(&end).map(|(at, _)| at).find(|at| {
                    rest[..*at].ends_with('\n')
                        && matches!(
                            rest[at + end.len()..].chars().next(),
                            None | Some('\r' | '\n')
                        )
                })?;
                let value = rest[..at].trim_matches(['\r', '\n']);
                (!value.is_empty()).then(|| (name.to_owned(), value.to_owned()))
            })
            .collect()
    }

    fn read_shell(
        shell: &str,
        env: &Env,
        limit: Duration,
    ) -> Result<BTreeMap<String, String>, String> {
        let mut command = Command::new(shell);
        command
            .args(["-ilc", &capture_command(shell)])
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(home) = text(env, "HOME").filter(|h| Path::new(h).is_dir()) {
            command.current_dir(home);
        }
        // SAFETY: `setsid` is async-signal-safe and touches no memory. A session of its own keeps
        // an interactive shell away from the terminal Ochre was started in.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        let result = match child.stdout.take() {
            Some(stdout) => read_until(&mut child, stdout, Instant::now() + limit),
            None => Err("it has no output".into()),
        };
        // Only the shell: jobs its profile started are meant to outlive it.
        let _ = child.kill();
        let _ = child.wait();
        Ok(values_of(&result?))
    }

    /// Reads until the shell ended and its last marker is in, or `deadline`. The end of the output
    /// is not waited for: a job the profile left running can hold it open.
    fn read_until(
        child: &mut Child,
        mut stdout: ChildStdout,
        deadline: Instant,
    ) -> Result<String, String> {
        use std::os::fd::AsRawFd;
        let fd = stdout.as_raw_fd();
        let last = names().last().map(end_mark).unwrap_or_default();
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        let mut open = true;
        let mut exited = None;
        loop {
            if exited.is_none() {
                exited = child.try_wait().map_err(|e| e.to_string())?;
            }
            if let Some(status) = exited {
                let text = String::from_utf8_lossy(&bytes);
                if text.contains(&last) || !open {
                    return if status.success() {
                        Ok(text.into_owned())
                    } else {
                        Err(format!("it ended with {status}"))
                    };
                }
            }
            if Instant::now() >= deadline {
                return Err("it did not answer in time".into());
            }
            if !open {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            let mut poll = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid `pollfd` whose descriptor `stdout` keeps open.
            if unsafe { libc::poll(&mut poll, 1, 20) } <= 0 {
                continue;
            }
            match stdout.read(&mut chunk) {
                Ok(0) => open = false,
                Ok(n) => bytes.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.to_string()),
            }
            if bytes.len() > MAX_OUTPUT {
                return Err("its output is too long".into());
            }
        }
    }

    /// `first`'s folders, then the ones only `second` has.
    fn merge_paths(first: &str, second: &str) -> String {
        let mut seen = std::collections::HashSet::new();
        let entries = first.split(':').chain(second.split(':'));
        let kept: Vec<&str> = entries
            .filter(|e| !e.is_empty() && seen.insert(*e))
            .collect();
        kept.join(":")
    }

    fn merged(inherited: &Env, shell: &BTreeMap<String, String>) -> Env {
        let mut env = inherited.clone();
        if let Some(path) = shell.get("PATH") {
            let path = merge_paths(path, text(inherited, "PATH").unwrap_or_default());
            env.insert("PATH".into(), path.into());
        }
        let mut put = |name: &str| {
            if let Some(value) = shell.get(name) {
                env.insert(name.into(), value.into());
            }
        };
        SHELL_WINS.iter().for_each(|name| put(name));
        let missing = |name: &&&str| text(inherited, name).is_none();
        FILLED_IN.iter().filter(missing).for_each(|name| put(name));
        if ANDROID.iter().all(|name| missing(&name)) {
            ANDROID.iter().for_each(|name| put(name));
        }
        find_bus(&mut env);
        env
    }

    /// The environment when no shell answered: the usual folders of command line tools go last,
    /// so whatever the caller's PATH names still wins.
    fn without_answer(inherited: &Env) -> Env {
        let mut env = inherited.clone();
        let home = text(inherited, "HOME").map(PathBuf::from);
        let known: Vec<String> = tool_folders(home.as_deref())
            .into_iter()
            .filter(|dir| dir.is_dir())
            .filter_map(|dir| dir.into_os_string().into_string().ok())
            .collect();
        let path = merge_paths(
            text(inherited, "PATH").unwrap_or("/usr/local/bin:/usr/bin:/bin"),
            &known.join(":"),
        );
        env.insert("PATH".into(), path.into());
        find_bus(&mut env);
        env
    }

    fn tool_folders(home: Option<&Path>) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = [
            "/home/linuxbrew/.linuxbrew/bin",
            "/usr/local/bin",
            "/nix/var/nix/profiles/default/bin",
            "/snap/bin",
        ]
        .map(PathBuf::from)
        .into();
        let Some(home) = home else { return dirs };
        dirs.extend(
            [
                ".local/bin",
                ".npm-global/bin",
                ".bun/bin",
                ".volta/bin",
                ".asdf/shims",
                ".local/share/mise/shims",
                ".local/share/pnpm",
                ".local/share/fnm/aliases/default/bin",
                ".opencode/bin",
                ".cargo/bin",
                ".nix-profile/bin",
            ]
            .map(|dir| home.join(dir)),
        );
        dirs.extend(newest_nvm(&home.join(".nvm/versions/node")));
        dirs
    }

    /// nvm has no fixed folder for its current version: the newest one installed.
    fn newest_nvm(versions: &Path) -> Option<PathBuf> {
        let number = |name: &str| -> Option<Vec<u32>> {
            name.strip_prefix('v')?
                .split('.')
                .map(|part| part.parse().ok())
                .collect()
        };
        std::fs::read_dir(versions)
            .ok()?
            .flatten()
            .filter_map(|e| Some((number(e.file_name().to_str()?)?, e.path())))
            .max()
            .map(|(_, dir)| dir.join("bin"))
    }

    /// The session bus at its usual place when nothing names one.
    fn find_bus(env: &mut Env) {
        if text(env, "DBUS_SESSION_BUS_ADDRESS").is_some() {
            return;
        }
        // SAFETY: `getuid` cannot fail and has no preconditions.
        let own = format!("/run/user/{}", unsafe { libc::getuid() });
        let named = text(env, "XDG_RUNTIME_DIR").map(|d| d.trim_end_matches('/').to_owned());
        let bus = named
            .into_iter()
            .chain([own])
            .map(|dir| format!("{dir}/bus"))
            .find(|bus| Path::new(bus).exists());
        if let Some(bus) = bus {
            env.insert(
                "DBUS_SESSION_BUS_ADDRESS".into(),
                format!("unix:path={bus}").into(),
            );
        }
    }

    /// The cache is for one account and shell setup.
    fn cache_key(env: &Env) -> String {
        ["HOME", "SHELL", "ZDOTDIR"]
            .map(|name| text(env, name).unwrap_or_default())
            .join("\n")
    }

    #[derive(serde::Serialize, serde::Deserialize)]
    struct Cache {
        version: u32,
        key: String,
        environment: BTreeMap<String, String>,
    }

    fn read_cache(path: &Path, key: &str) -> Option<BTreeMap<String, String>> {
        let cache: Cache = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        (cache.version == 1 && cache.key == key && cache.environment.contains_key("PATH"))
            .then_some(cache.environment)
    }

    fn apply_cached(env: &mut Env, cached: &BTreeMap<String, String>) {
        for name in CACHED {
            let Some(value) = cached.get(name) else {
                continue;
            };
            if name == "PATH" {
                let path = merge_paths(value, text(env, "PATH").unwrap_or_default());
                env.insert("PATH".into(), path.into());
            } else if name == "__MISE_DIFF" || text(env, name).is_none() {
                env.insert(name.into(), value.into());
            }
        }
    }

    fn write_cache(path: &Path, key: &str, env: &Env) {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let environment = CACHED
            .iter()
            .filter_map(|name| Some(((*name).to_owned(), text(env, name)?.to_owned())))
            .collect();
        let cache = Cache {
            version: 1,
            key: key.to_owned(),
            environment,
        };
        let staged = path.with_extension("json.tmp");
        let write = || -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&staged)?;
            file.write_all(&serde_json::to_vec(&cache)?)?;
            std::fs::rename(&staged, path)
        };
        if let Err(e) = write() {
            eprintln!("ochre: could not keep the shell environment: {e}");
        }
    }

    unsafe extern "C" {
        static mut environ: *mut *mut c_char;
    }

    /// Makes `env` this process's environment while other threads run. `setenv` may free the list
    /// another thread's `getenv` is reading; here a complete new list takes the old one's place
    /// and the old one is never freed, so a reader sees one or the other. Each call leaks a few
    /// kilobytes, and there are only a few calls per run.
    fn replace_environment(env: &Env) {
        let mut list: Vec<*mut c_char> = env
            .iter()
            .filter_map(|(name, value)| {
                let mut line = name.clone().into_vec();
                line.push(b'=');
                line.extend_from_slice(value.as_bytes());
                CString::new(line).ok().map(CString::into_raw)
            })
            .collect();
        list.push(std::ptr::null_mut());
        let list = Box::leak(list.into_boxed_slice()).as_mut_ptr();
        // SAFETY: `environ` is a pointer-sized, aligned global that lives as long as the process,
        // and `list` is a NULL-ended array of NUL-ended strings that is never freed.
        unsafe { AtomicPtr::from_ptr(&raw mut environ) }.store(list, Ordering::Release);
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn find(shell: &str) -> Option<String> {
            ["/bin", "/usr/bin", "/usr/local/bin"]
                .iter()
                .map(|dir| format!("{dir}/{shell}"))
                .find(|p| Path::new(p).is_file())
        }

        /// A home whose profiles, for every shell, are `body`.
        fn home(body: &str) -> (tempfile::TempDir, Env) {
            let dir = tempfile::tempdir().expect("home");
            for file in [".bash_profile", ".zshrc", ".profile"] {
                std::fs::write(dir.path().join(file), body).expect("profile");
            }
            let fish = dir.path().join(".config/fish");
            std::fs::create_dir_all(&fish).expect("fish folder");
            std::fs::write(fish.join("config.fish"), body).expect("fish profile");
            let env = Env::from([
                ("HOME".into(), dir.path().into()),
                ("PATH".into(), "/usr/bin:/bin".into()),
            ]);
            (dir, env)
        }

        const LIMIT: Duration = Duration::from_secs(20);

        /// The shells of this machine; bash and dash are always there.
        fn each_shell(check: impl Fn(&str)) {
            for name in ["bash", "dash", "zsh", "fish"] {
                match find(name) {
                    Some(shell) => check(&shell),
                    None => assert!(!matches!(name, "bash"), "{name} is missing"),
                }
            }
        }

        #[test]
        fn every_shell_gives_the_path_and_variables_of_its_profile() {
            each_shell(|shell| {
                let fish = shell.ends_with("fish");
                let body = if fish {
                    "echo welcome\nset -gx PATH /opt/tools/bin $PATH\nset -gx SSH_AUTH_SOCK '/tmp/a b'\n"
                } else {
                    "echo welcome\nexport PATH=\"/opt/tools/bin:$PATH\" SSH_AUTH_SOCK='/tmp/a b'\n"
                };
                let (_dir, env) = home(body);
                let values = read_shell(shell, &env, LIMIT).expect(shell);
                // The system's own profile may add folders at the end.
                assert!(
                    values["PATH"].starts_with("/opt/tools/bin:/usr/bin:/bin"),
                    "{shell}: {values:?}"
                );
                assert_eq!(values["SSH_AUTH_SOCK"], "/tmp/a b", "{shell}");
                assert!(!values.contains_key("JAVA_HOME"), "{shell}");
            });
        }

        #[test]
        fn a_profile_that_hangs_costs_the_limit_and_no_more() {
            each_shell(|shell| {
                let (_dir, env) = home("sleep 60\n");
                let started = Instant::now();
                let error = read_shell(shell, &env, Duration::from_millis(400)).expect_err(shell);
                assert!(error.contains("in time"), "{shell}: {error}");
                assert!(started.elapsed() < Duration::from_secs(10), "{shell}");
            });
        }

        #[test]
        fn a_job_the_profile_leaves_running_holds_nothing_up() {
            each_shell(|shell| {
                let (_dir, env) = home("sleep 30 &\n");
                let started = Instant::now();
                let values = read_shell(shell, &env, LIMIT).expect(shell);
                assert!(values["PATH"].starts_with("/usr/bin:/bin"), "{shell}");
                assert!(started.elapsed() < Duration::from_secs(15), "{shell}");
            });
        }

        #[test]
        fn a_profile_that_runs_exec_or_exits_gives_no_wrong_answer() {
            each_shell(|shell| {
                for body in ["exec true\n", "exit 0\n", "exit 3\n"] {
                    let (_dir, env) = home(body);
                    let values = read_shell(shell, &env, LIMIT).unwrap_or_default();
                    // `exit` ends only the config file in fish, which then still answers.
                    if shell.ends_with("fish") && body.starts_with("exit") {
                        assert!(values["PATH"].starts_with("/usr/bin:/bin"), "{body}");
                    } else {
                        assert!(!values.contains_key("PATH"), "{shell} {body}");
                    }
                }
            });
        }

        #[test]
        fn the_next_shell_is_asked_and_counts_as_a_fallback() {
            let (_dir, env) = home("");
            let shells = Shells {
                all: vec!["/no/such/shell".into(), find("bash").expect("bash")],
                own: 1,
            };
            let found = discover(&shells, &env, (LIMIT, LIMIT)).expect("bash answers");
            assert!(!found.own_shell);
            assert!(found.values["PATH"].starts_with("/usr/bin:/bin"));
        }

        #[test]
        fn markers_count_only_as_lines() {
            let (start, end) = (start_mark("PATH"), end_mark("PATH"));
            let output = format!("hello\n{start}\n/a:{end}x:/b\n{end}\n");
            assert_eq!(values_of(&output)["PATH"], format!("/a:{end}x:/b"));
            assert!(values_of(&format!("{start}\n{end}\n")).is_empty());
            assert!(values_of(&format!("{start}\n/a\n")).is_empty());
        }

        #[test]
        fn the_shell_fills_in_what_is_missing() {
            let inherited = Env::from([
                ("PATH".into(), "/usr/bin:/mine".into()),
                ("SSH_AUTH_SOCK".into(), "/kept".into()),
                ("ANDROID_SDK_ROOT".into(), "/sdk".into()),
                ("DBUS_SESSION_BUS_ADDRESS".into(), "old".into()),
            ]);
            let shell = [
                ("PATH", "/tools:/usr/bin"),
                ("SSH_AUTH_SOCK", "/other"),
                ("JAVA_HOME", "/jdk"),
                ("ANDROID_HOME", "/other-sdk"),
                ("DBUS_SESSION_BUS_ADDRESS", "new"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into();
            let env = merged(&inherited, &shell);
            assert_eq!(text(&env, "PATH"), Some("/tools:/usr/bin:/mine"));
            assert_eq!(text(&env, "SSH_AUTH_SOCK"), Some("/kept"));
            assert_eq!(text(&env, "JAVA_HOME"), Some("/jdk"));
            assert_eq!(text(&env, "ANDROID_HOME"), None);
            assert_eq!(text(&env, "DBUS_SESSION_BUS_ADDRESS"), Some("new"));
        }

        #[test]
        fn without_an_answer_the_usual_folders_are_added_last() {
            let (dir, env) = home("");
            for made in [
                ".local/bin",
                ".nvm/versions/node/v9.9.0/bin",
                ".nvm/versions/node/v22.1.0/bin",
            ] {
                std::fs::create_dir_all(dir.path().join(made)).expect("folder");
            }
            let env = without_answer(&env);
            let path = text(&env, "PATH").expect("path");
            assert!(path.starts_with("/usr/bin:/bin:"), "{path}");
            assert!(path.contains("/.local/bin"), "{path}");
            assert!(path.ends_with("v22.1.0/bin"), "{path}");
        }

        #[test]
        fn the_cache_serves_the_same_shell_only() {
            let dir = tempfile::tempdir().expect("dir");
            let file = dir.path().join("cache.json");
            let env = Env::from([
                ("PATH".into(), "/tools".into()),
                ("SSH_AUTH_SOCK".into(), "/session".into()),
            ]);
            write_cache(&file, "zsh", &env);
            assert!(read_cache(&file, "fish").is_none());
            let cached = read_cache(&file, "zsh").expect("cached");
            assert!(!cached.contains_key("SSH_AUTH_SOCK"));
            let mut now = Env::from([("PATH".into(), "/usr/bin".into())]);
            apply_cached(&mut now, &cached);
            assert_eq!(text(&now, "PATH"), Some("/tools:/usr/bin"));
            std::fs::write(&file, "{").expect("broken");
            assert!(read_cache(&file, "zsh").is_none());
        }

        /// Readers in Rust and C run while the list is replaced, and a child gets the new one.
        #[test]
        fn the_environment_changes_under_running_threads() {
            let before: Env = std::env::vars_os().collect();
            let stop = std::sync::atomic::AtomicBool::new(false);
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        while !stop.load(Ordering::Relaxed) {
                            assert!(std::env::var_os("PATH").is_some());
                            // SAFETY: the name is NUL-ended; the answer is only compared.
                            let path = unsafe { libc::getenv(c"PATH".as_ptr()) };
                            assert!(!path.is_null());
                        }
                    });
                }
                for n in 0..200 {
                    let mut env = before.clone();
                    env.insert("OCHRE_SHELL_ENV_TEST".into(), n.to_string().into());
                    replace_environment(&env);
                }
                stop.store(true, Ordering::Relaxed);
            });
            let out = Command::new("/usr/bin/printenv")
                .arg("OCHRE_SHELL_ENV_TEST")
                .output()
                .expect("printenv");
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "199");
            replace_environment(&before);
        }
    }
}
