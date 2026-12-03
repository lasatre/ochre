//! Writing a session folder: `<home>/triage/<time>/context.md` and the playbook prompt (T3's
//! `triageSession.ts`).

use std::path::{Path, PathBuf};

use super::PROMPT_FILE_NAME;
use super::context::{
    ContextInput, Entry, SourceClone, TriagePaths, build_context, build_seed_prompt,
};

/// The source cache the playbook clones into, one subdirectory per commit.
pub fn source_cache_dir(home: &Path) -> PathBuf {
    home.join("source")
}

/// The files of one triage session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub dir: PathBuf,
    pub context_file: PathBuf,
    pub prompt_file: PathBuf,
}

/// What `<home>/endpoint.json` says about the owner, without asking it (no owner is started).
pub fn describe_owner(home: &Path) -> String {
    let Some(state) = std::fs::read(home.join("endpoint.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    else {
        return "not running (no endpoint.json; Ochre may never have started here)".to_owned();
    };
    let port = state["port"].as_u64().unwrap_or(0);
    let Some(pid) = state["pid"].as_u64().and_then(|p| u32::try_from(p).ok()) else {
        return "not running (endpoint.json names no pid)".to_owned();
    };
    let pid_key = sysinfo::Pid::from_u32(pid);
    let mut system = sysinfo::System::new();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&[pid_key]),
        true,
        sysinfo::ProcessRefreshKind::nothing().with_exe(sysinfo::UpdateKind::Always),
    );
    let ochre = system.process(pid_key).filter(|p| {
        p.name()
            .to_string_lossy()
            .to_ascii_lowercase()
            .starts_with("ochre")
    });
    match ochre {
        Some(process) => {
            let exe = process
                .exe()
                .map_or_else(|| "unknown".to_owned(), |e| e.display().to_string());
            format!(
                "running (pid {pid}, http://127.0.0.1:{port}/mcp, executable {exe}; version not recorded, run it with --version)"
            )
        }
        None => format!(
            "not running (state file is stale: pid {pid} is dead or belongs to another program; last port {port})"
        ),
    }
}

fn os_line() -> String {
    let release = sysinfo::System::long_os_version()
        .or_else(sysinfo::System::kernel_version)
        .unwrap_or_else(|| "unknown release".to_owned());
    format!(
        "{} {} ({release})",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// Writes `context.md` and the playbook prompt into a fresh `<home>/triage/<time>` folder. Both
/// `ochre triage` and the in-app entry point start from these files.
pub fn write_session(
    home: &Path,
    trace: &crate::trace::TraceConfig,
    entry: Entry,
    owner: String,
    source_clone: Option<SourceClone>,
) -> std::io::Result<Session> {
    let home = std::path::absolute(home).unwrap_or_else(|_| home.to_owned());
    let now = chrono::Utc::now();
    let stamp = now
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
        .replace([':', '.'], "-");
    let dir = home.join("triage").join(stamp);
    std::fs::create_dir_all(&dir)?;

    let context_file = dir.join("context.md");
    std::fs::write(
        &context_file,
        build_context(&ContextInput {
            generated_at: now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
            entry: entry.clone(),
            os: os_line(),
            owner,
            source_clone,
            paths: TriagePaths::of(&home, trace),
        }),
    )?;
    let prompt_file = dir.join(PROMPT_FILE_NAME);
    std::fs::write(&prompt_file, build_seed_prompt(&context_file, &entry))?;
    Ok(Session {
        dir,
        context_file,
        prompt_file,
    })
}
