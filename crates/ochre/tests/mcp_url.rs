//! `ochre mcp url` (T3's `t3 mcp url`): the running owner's MCP URL, and a clear error when none
//! runs. Uses a throwaway data directory and starts its own owner, which it stops by handle.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn ochre(home: &std::path::Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ochre"));
    cmd.args(args)
        .env("OCHRE_HOME", home)
        // Never reach a real agent CLI or forge from a test.
        .env("OCHRE_CLAUDE_BIN", "ochre-no-such-claude")
        .env("OCHRE_GH_BIN", "ochre-no-such-gh")
        .env("OCHRE_GLAB_BIN", "ochre-no-such-glab")
        .env("OCHRE_MODEL_MANIFEST_URL", "off")
        .stdin(Stdio::null());
    cmd
}

#[test]
fn it_prints_the_running_owners_url_and_says_so_when_none_runs() {
    let home = tempfile::tempdir().unwrap();
    let none = ochre(home.path(), &["mcp", "url"]).output().unwrap();
    assert!(!none.status.success());
    let error = String::from_utf8_lossy(&none.stderr);
    assert!(error.contains("No running Ochre server uses"), "{error}");
    assert!(error.contains("Start Ochre, then retry."), "{error}");

    let mut owner = ochre(home.path(), &["serve"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let endpoint = home.path().join("endpoint.json");
    let deadline = Instant::now() + Duration::from_secs(60);
    let url = loop {
        let out = ochre(home.path(), &["mcp", "url"]).output().unwrap();
        if out.status.success() {
            break out;
        }
        if Instant::now() > deadline {
            let _ = owner.kill();
            panic!(
                "the owner never answered; endpoint file: {}",
                endpoint.exists()
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let json = ochre(home.path(), &["mcp", "url", "--json"])
        .output()
        .unwrap();
    let _ = owner.kill();
    let _ = owner.wait();
    let printed = String::from_utf8_lossy(&url.stdout).trim().to_owned();
    assert!(
        printed.starts_with("http://127.0.0.1:") && printed.ends_with("/mcp"),
        "{printed}"
    );
    assert!(
        !printed.contains("Bearer") && !printed.contains(' '),
        "{printed}"
    );
    let parsed: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(parsed["url"], printed);
    assert_eq!(parsed["connect"], false);
}
