//! The agent surface of projects that span several repositories: added folders on `project_create`
//! and `project_update`, the repositories and layout commands `project_read` shows, and the limits
//! on the project's own commands.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_engine::{Config, Ochre};
use ochre_mcp::tools::{ToolError, call};
use serde_json::json;
use std::path::Path;

fn ok(result: Result<serde_json::Value, ToolError>) -> serde_json::Value {
    result.unwrap_or_else(|e| panic!("{}", e.0))
}

fn repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ],
    ] {
        assert!(
            std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap()
                .success()
        );
    }
}

async fn open() -> (Ochre, ochre_testdir::TempDir, ochre_testdir::TempDir) {
    let home = ochre_testdir::tempdir().unwrap();
    let work = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: None,
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    (ochre, home, work)
}

#[tokio::test]
async fn folders_are_added_listed_and_removed_through_the_project_tools() {
    let (ochre, _home, work) = open().await;
    let shop = work.path().join("shop");
    repo(&shop.join("api"));
    let elsewhere = work.path().join("elsewhere");
    repo(&elsewhere);
    let created = ok(call(
        &ochre,
        "project_create",
        &json!({ "title": "shop", "workspace_root": shop, "tracked_folders": [{ "path": elsewhere }] }),
    )
    .await);
    let id = created["project_id"].as_str().unwrap().to_owned();
    let read = ok(call(&ochre, "project_read", &json!({ "project_id": id })).await);
    let folders = read["folders"].as_array().unwrap();
    let listed: Vec<_> = folders
        .iter()
        .map(|f| {
            (
                f["name"].as_str().unwrap(),
                f["state"].as_str().unwrap(),
                f["discovered"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(listed, [("api", "git", true), ("elsewhere", "git", false)]);
    assert_eq!(read["worktree_layout"], json!([]));

    let relative = call(
        &ochre,
        "project_update",
        &json!({ "project_id": id, "track_folders": [{ "path": "relative/dir" }] }),
    )
    .await;
    assert!(relative.is_err(), "an added folder is an absolute path");
    ok(call(
        &ochre,
        "project_update",
        &json!({ "project_id": id, "untrack_folders": [elsewhere] }),
    )
    .await);
    let read = ok(call(&ochre, "project_read", &json!({ "project_id": id })).await);
    assert_eq!(read["folders"].as_array().unwrap().len(), 1);
    assert!(
        elsewhere.join(".git").exists(),
        "removing never deletes files"
    );
}

#[tokio::test]
async fn project_read_shows_the_layout_commands_and_agents_get_no_way_to_approve_them() {
    let (ochre, _home, work) = open().await;
    let shop = work.path().join("shop");
    repo(&shop.join("api"));
    std::fs::write(
        shop.join("t3.json"),
        json!({ "worktreeLayout": { "create": "./new.sh", "remove": "./rm.sh" } }).to_string(),
    )
    .unwrap();
    let id = ok(call(
        &ochre,
        "project_create",
        &json!({ "title": "shop", "workspace_root": shop }),
    )
    .await)["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let read = ok(call(&ochre, "project_read", &json!({ "project_id": id })).await);
    let layout = read["worktree_layout"].as_array().unwrap();
    assert_eq!(layout.len(), 2);
    assert!(layout.iter().all(|c| c["approved"] == false));
    // There is no tool that approves a command.
    let names: Vec<String> = ochre_mcp::tools::definitions()
        .iter()
        .map(|d| d["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        !names
            .iter()
            .any(|n| n.contains("approve") || n.contains("layout"))
    );
}

#[tokio::test]
async fn git_tools_work_in_a_folders_only_repository_and_ask_which_of_several() {
    let (ochre, _home, work) = open().await;
    let desk = work.path().join("desk");
    repo(&desk.join("code").join("api"));
    let created = ok(call(
        &ochre,
        "project_create",
        &json!({ "title": "desk", "workspace_root": desk }),
    )
    .await);
    let id = created["project_id"].as_str().unwrap().to_owned();
    let refs = ok(call(&ochre, "git_refs", &json!({ "project_id": id })).await);
    assert_eq!(refs["refs"][0]["name"], "main");
    assert!(refs.get("repositories").is_none(), "one needs no choice");
    ok(call(
        &ochre,
        "git_switch_ref",
        &json!({ "project_id": id, "ref": "idea", "create": true }),
    )
    .await);
    let status = ok(call(&ochre, "git_status", &json!({ "project_id": id })).await);
    assert_eq!(status["local"]["ref_name"], "idea");

    // A second repository appears: a write has to say which it means.
    repo(&desk.join("web"));
    ok(call(&ochre, "project_read", &json!({ "project_id": id })).await);
    let refs = ok(call(&ochre, "git_refs", &json!({ "project_id": id })).await);
    assert_eq!(refs["repositories"].as_array().unwrap().len(), 2);
    let unnamed = json!({ "project_id": id, "ref": "other", "create": true });
    let refused = call(&ochre, "git_switch_ref", &unnamed).await.unwrap_err();
    assert!(
        refused.0.contains("api") && refused.0.contains("web"),
        "{}",
        refused.0
    );
    let named = json!({ "project_id": id, "repository": "web", "ref": "other", "create": true });
    ok(call(&ochre, "git_switch_ref", &named).await);
    let status = |name: &str| json!({ "project_id": id, "repository": name });
    let web = ok(call(&ochre, "git_status", &status("web")).await);
    let api = ok(call(&ochre, "git_status", &status("api")).await);
    assert_eq!(
        (&web["local"]["ref_name"], &api["local"]["ref_name"]),
        (&json!("other"), &json!("idea"))
    );
}
