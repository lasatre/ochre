//! The text files a triage session is made of: the context, the seed prompt and the one-line
//! prompts that point an agent at them (T3's `triagePrompt.ts`).

use std::path::{Path, PathBuf};

use super::{playbook::playbook, repository_url};

/// Where the session started: the `ochre triage` CLI, or "Triage an issue" in the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Cli {
        cli_version: String,
        launched_as: String,
    },
    App {
        client: String,
    },
}

/// A clone made before the session started, or why it could not be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceClone {
    Cloned {
        directory: PathBuf,
        git_ref: String,
        commit: String,
        version: String,
    },
    Cloning {
        directory: PathBuf,
        git_ref: String,
        commit: String,
        version: String,
    },
    Failed {
        version: String,
        reason: String,
    },
}

/// The client that asked for in-app triage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TriageClient {
    pub label: Option<String>,
    pub app_version: Option<String>,
    pub os: Option<String>,
}

impl TriageClient {
    /// T3's `describeClient`: "Ochre desktop version 0.1.0 on windows".
    pub fn describe(&self) -> String {
        [
            Some(
                self.label
                    .clone()
                    .unwrap_or_else(|| "an unknown client".to_owned()),
            ),
            self.app_version.as_ref().map(|v| format!("version {v}")),
            self.os.as_ref().map(|os| format!("on {os}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
    }
}

/// Every path the context names, from Ochre's own layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriagePaths {
    pub home: PathBuf,
    pub database: PathBuf,
    pub settings: PathBuf,
    pub logs_dir: PathBuf,
    pub child_log: PathBuf,
    pub trace: PathBuf,
    pub trace_backups: u32,
    pub terminal_logs: PathBuf,
    pub endpoint: PathBuf,
    pub secrets_dir: PathBuf,
    pub source_cache: PathBuf,
}

impl TriagePaths {
    pub fn of(home: &Path, trace: &crate::trace::TraceConfig) -> Self {
        let logs_dir = crate::trace::logs_dir(home);
        Self {
            home: home.to_owned(),
            database: home.join("ochre.sqlite"),
            settings: crate::settings::path(home),
            child_log: logs_dir.join("server-child.log"),
            trace: trace.path.clone(),
            trace_backups: trace.max_files,
            terminal_logs: logs_dir.join("terminals"),
            logs_dir,
            endpoint: ochre_endpoint_path(home),
            secrets_dir: home.join("secrets"),
            source_cache: super::source_cache_dir(home),
        }
    }
}

/// `<home>/endpoint.json`, which holds the owner's bearer token.
fn ochre_endpoint_path(home: &Path) -> PathBuf {
    home.join("endpoint.json")
}

pub struct ContextInput {
    pub generated_at: String,
    pub entry: Entry,
    pub os: String,
    pub owner: String,
    pub source_clone: Option<SourceClone>,
    pub paths: TriagePaths,
}

/// T3's `serializeComposerFileLink`: a Markdown link the composer shows as a file chip.
pub fn composer_file_link(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let mut label = String::new();
    for c in name.chars() {
        match c {
            '[' => label.push_str("&#91;"),
            ']' => label.push_str("&#93;"),
            '\\' | '*' | '_' | '~' | '&' => {
                label.push('\\');
                label.push(c);
            }
            c => label.push(c),
        }
    }
    let mut destination = String::new();
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*';,/:@=+$".contains(&b) {
            destination.push(b as char);
        } else {
            destination.push_str(&format!("%{b:02X}"));
        }
    }
    let prefix = if needs_dot_slash(path) { "./" } else { "" };
    format!("[{label}]({prefix}{destination})")
}

/// A relative path that starts like a URI scheme (`a:b`) needs `./`; rooted and drive paths
/// never do.
fn needs_dot_slash(path: &str) -> bool {
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    if path.is_empty() || drive || path.starts_with(['/', '\\']) {
        return false;
    }
    path.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    })
}

/// One argv-safe line naming the prompt file: Windows `.cmd` shims cannot carry a multiline
/// playbook in argv.
pub fn build_launch_prompt(prompt_file: &Path) -> String {
    format!(
        "Read the file \"{}\" and follow its instructions exactly: it is your Ochre triage playbook, and it starts with asking the user what went wrong.",
        prompt_file.display()
    )
}

/// The composer text an in-app session opens with. The file link renders as a chip, and the
/// user writes what went wrong after it, so the first turn already carries the description.
pub fn build_app_prompt(prompt_file: &Path) -> String {
    format!(
        "Read {} and follow it. ",
        composer_file_link(&prompt_file.display().to_string())
    )
}

pub fn build_seed_prompt(context_file: &Path, entry: &Entry) -> String {
    let (how, follow) = match entry {
        Entry::Cli { .. } => (
            "with `ochre triage`",
            "Follow the playbook below, starting by asking the user what went wrong.",
        ),
        Entry::App { .. } => (
            "from the Ochre app",
            "Follow the playbook below. The message that sent you here may already describe what went wrong; if it does not, start by asking.",
        ),
    };
    format!(
        "An Ochre user is having a problem with their install and started this session {how}.\n\nMachine facts (versions, OS, paths, owner liveness) are in the triage context file:\n\n    {}\n\n{follow}\n\n---\n\n{}",
        context_file.display(),
        playbook()
    )
}

fn source_section(clone: &SourceClone) -> String {
    let (directory, git_ref, commit, version, cloned) = match clone {
        SourceClone::Failed { version, reason } => {
            return format!(
                "\n## Source\n\nOchre could not clone the source for its version ({version}): {reason}\nClone it as step 4 describes.\n"
            );
        }
        SourceClone::Cloned {
            directory,
            git_ref,
            commit,
            version,
        } => (directory, git_ref, commit, version, true),
        SourceClone::Cloning {
            directory,
            git_ref,
            commit,
            version,
        } => (directory, git_ref, commit, version, false),
    };
    let verb = if cloned {
        "Ochre cloned"
    } else {
        "Ochre is cloning"
    };
    let what = if git_ref == "main" {
        format!("main, since its version ({version}) has no release tag")
    } else {
        format!("the source for its own version ({version})")
    };
    let wait = if cloned {
        ""
    } else {
        "\nThe folder appears only when the clone is complete. Wait for it instead of\ncloning again. If it has not appeared after a few minutes, clone as step 4\ndescribes.\n"
    };
    format!(
        "\n## Source\n\n{verb} {what}:\n\n    {}  ({git_ref}, commit {commit})\n{wait}\nUse it when the bug happened on this build. When it happened on another\nbuild, clone that version as step 4 describes.\n",
        directory.display()
    )
}

const IN_APP_SECTION: &str = "\n## This session runs inside Ochre\n\nYou are a thread inside the Ochre owner process described above. Stopping,\nrestarting, or killing that process, or closing the Ochre window, ends this\nsession. When a fix needs one of those, give the user the exact steps and let\nthem do it. The database is in use by that process: read it, never lock it.\n";

pub fn build_context(input: &ContextInput) -> String {
    let (generated_by, before, after) = match &input.entry {
        Entry::Cli {
            cli_version,
            launched_as,
        } => (
            "`ochre triage`".to_owned(),
            format!(
                "- Triage CLI version: {cli_version} (the `ochre` that ran this command; the bug may have happened on another build)"
            ),
            Some(format!("- CLI launched as: {launched_as}")),
        ),
        Entry::App { client } => (
            "the Ochre app".to_owned(),
            format!(
                "- Started from: {client} (the client the user pressed \"Triage an issue\" in; the bug may have happened on another build)"
            ),
            None,
        ),
    };
    let after = after.map(|a| format!("{a}\n")).unwrap_or_default();
    let in_app = if matches!(input.entry, Entry::App { .. }) {
        IN_APP_SECTION
    } else {
        ""
    };
    let source = input
        .source_clone
        .as_ref()
        .map(source_section)
        .unwrap_or_default();
    let p = &input.paths;
    format!(
        "# Ochre triage context\n\nGenerated by {generated_by} at {generated_at}.\n\n{before}\n- OS: {os}\n{after}- Owner process: {owner}\n- Repo: {repo}\n{in_app}{source}\n## Paths\n\n- Data dir (OCHRE_HOME): {home}\n- Database (SQLite; open it read-only, write only with the user's explicit permission and never while Ochre runs): {database}\n- Settings: {settings}\n- Logs dir: {logs}\n- Background owner log (what an `ochre serve` started by the CLI or an MCP client printed; starts over past 10 MiB): {child_log}\n- Server trace (ndjson; rotated copies `.1` to `.{backups}` beside it): {trace}\n- Terminal logs: {terminals}\n- Owner endpoint file (holds a bearer token; NEVER read this): {endpoint}\n- Secrets dir (NEVER read this): {secrets}\n- Source cache dir (clone the repo here): {source_cache}\n",
        generated_at = input.generated_at,
        os = input.os,
        owner = input.owner,
        repo = repository_url(),
        home = p.home.display(),
        database = p.database.display(),
        settings = p.settings.display(),
        logs = p.logs_dir.display(),
        child_log = p.child_log.display(),
        backups = p.trace_backups,
        trace = p.trace.display(),
        terminals = p.terminal_logs.display(),
        endpoint = p.endpoint.display(),
        secrets = p.secrets_dir.display(),
        source_cache = p.source_cache.display(),
    )
}
