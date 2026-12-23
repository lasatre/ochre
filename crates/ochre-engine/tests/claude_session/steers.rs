//! A steer while a command runs: the command moves to the background, so Claude reads it now (T3
//! #54965, #60333, #62921, #63219).

use super::*;
use ochre_engine::thread_run::SendMode;
use std::time::Instant;

impl Env {
    /// A turn that runs `prompt`'s command, and the log of the moves asked for.
    async fn busy(&self, prompt: &str) -> (ThreadId, PathBuf) {
        let log = self.dirs.0.path().join("moves.jsonl");
        let _ = std::fs::remove_file(&log);
        let value = log.to_string_lossy().into_owned();
        self.claude(|c| {
            c.env.insert("OCHRE_FAKE_CLAUDE_CONTROL_LOG".into(), value);
        });
        let thread = self.start(prompt, None).await;
        self.until("the call", |s| {
            s.items_of(&thread)
                .any(|i| matches!(i.kind, ItemKind::ToolCall { .. }))
                .then_some(())
        })
        .await;
        (thread, log)
    }
}

fn moves(log: &std::path::Path) -> usize {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .matches("background_tasks")
        .count()
}

#[tokio::test]
async fn claude_reads_a_persons_steer_while_the_command_goes_on() {
    let e = env().await;
    let (thread, log) = e.busy("slow-command").await;
    let sent = Instant::now();
    e.ochre.steer(&thread, "use the other port").await.unwrap();
    e.until("the move", |_| (moves(&log) > 0).then_some(()))
        .await;
    assert!(sent.elapsed() < Duration::from_secs(2), "at once");
    e.idle(&thread).await;
    assert_eq!(e.last_text(&thread), "steered: use the other port");
    assert_eq!(moves(&log), 1);
    assert_eq!(e.turns(&thread).len(), 1);
    // The command is no subagent.
    let threads = e.ochre.read(|s| s.threads.len());
    assert_eq!(threads, 1);
}

#[tokio::test]
async fn a_move_claude_code_is_not_ready_for_is_tried_again() {
    let e = env().await;
    let (thread, log) = e.busy("slow-command:2").await;
    e.ochre.steer(&thread, "hurry").await.unwrap();
    e.idle(&thread).await;
    assert_eq!(e.last_text(&thread), "steered: hurry");
    assert_eq!(moves(&log), 3);
}

#[tokio::test]
async fn a_steer_nobody_typed_gives_the_command_three_seconds() {
    let e = env().await;
    let (thread, log) = e.busy("slow-command").await;
    let sent = Instant::now();
    e.ochre
        .send_from(
            None,
            &thread,
            "the docs are green",
            SendMode::Steer,
            false,
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(moves(&log), 0);
    e.idle(&thread).await;
    assert!(sent.elapsed() >= Duration::from_millis(2500));
    assert_eq!(moves(&log), 1);
    assert_eq!(e.last_text(&thread), "steered: the docs are green");
}

#[tokio::test]
async fn a_command_a_later_call_waits_on_stays() {
    let e = env().await;
    let (thread, log) = e.busy("slow-batch").await;
    e.ochre.steer(&thread, "hi").await.unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(moves(&log), 0);
    e.ochre.interrupt(&thread).await.unwrap();
    e.idle(&thread).await;
    assert_eq!(moves(&log), 0);
}

/// The placeholder its call returns is not the subagent's answer.
#[tokio::test]
async fn a_subagent_moved_for_a_steer_goes_on() {
    let e = env().await;
    let (thread, log) = e.busy("slow-agent").await;
    e.ochre.steer(&thread, "hi").await.unwrap();
    e.idle(&thread).await;
    assert_eq!(moves(&log), 1);
    let child = e
        .ochre
        .read(|s| {
            s.threads
                .values()
                .find(|t| t.provider_subagent.is_some())
                .map(|t| t.id.clone())
        })
        .unwrap();
    assert_eq!(e.texts(&child), ["Found config.toml"]);
}

#[tokio::test]
async fn claude_is_told_who_moves_its_commands() {
    let e = env().await;
    let log = e.log_args();
    e.launch("hello").await;
    let prompt = value_of(&logged(&log)[0], "--append-system-prompt").unwrap();
    assert!(prompt.contains("\"Manually backgrounded by user\" means Ochre moved it"));
}
