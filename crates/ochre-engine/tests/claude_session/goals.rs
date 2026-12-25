//! A native fork copies its source's goal in Claude Code: neither a side chat nor a fork may
//! pursue it, and the source goes on with it.

use super::*;

const GOAL: &str = "/goal the release is out";
const ON: &str = "going on with: the release is out";

/// A thread with a goal that is never met, and the folder the fake keeps the goals in.
async fn with_goal() -> (Env, ThreadId, PathBuf) {
    let e = env().await;
    let goals = e.dirs.0.path().join("goals");
    std::fs::create_dir(&goals).unwrap();
    set(&e, "OCHRE_FAKE_CLAUDE_GOALS", goals.to_str().unwrap());
    let parent = e.launch(GOAL).await;
    (e, parent, goals)
}

fn set(e: &Env, name: &str, value: &str) {
    e.claude(|c| {
        c.env.insert(name.into(), value.into());
    });
}

fn kept(e: &Env, goals: &std::path::Path, thread: &ThreadId) -> String {
    let session = e.thread(thread).provider_session_id.unwrap();
    std::fs::read_to_string(goals.join(session)).unwrap()
}

async fn side_chat(e: &Env, parent: &ThreadId) -> ThreadId {
    let side = e.ochre.start_side_chat(parent, None, None).await.unwrap();
    assert!(e.thread(&side).provider_fork);
    side
}

async fn fork(e: &Env, source: &ThreadId) -> ThreadId {
    let turn = e.turns(source).pop().unwrap().id;
    let fork = e.ochre.fork_thread(source, &turn, "").await.unwrap();
    assert!(e.thread(&fork).provider_fork);
    fork
}

/// The fork answered `prompt` in one turn of its own, and shows nothing of the goal it dropped.
fn answered(e: &Env, thread: &ThreadId, prompt: &str, copied: usize) {
    let turns = e.turns(thread);
    assert_eq!(turns.len(), copied + 1);
    let turn = turns.last().unwrap();
    assert_eq!(turn.status, TurnStatus::Completed);
    let own: Vec<ItemKind> = e.ochre.read(|s| {
        s.items_of(thread)
            .filter(|i| i.turn_id == turn.id)
            .map(|i| i.kind.clone())
            .collect()
    });
    assert_eq!(own.len(), 2, "{own:?}");
    assert!(
        matches!(&own[1], ItemKind::AssistantText { text }
            if text.starts_with("echo: ") && text.contains(prompt)),
        "{own:?}"
    );
    assert_eq!(e.thread(thread).goal, None);
}

#[tokio::test]
async fn a_side_chat_and_a_fork_leave_the_goal_to_their_source() {
    let (e, parent, goals) = with_goal().await;
    let side = side_chat(&e, &parent).await;
    e.send(&side, "what is 2+2?").await;
    answered(&e, &side, "what is 2+2?", 0);

    let copy = fork(&e, &parent).await;
    e.send(&copy, "another way").await;
    answered(&e, &copy, "another way", 1);

    for thread in [&side, &copy] {
        assert_eq!(kept(&e, &goals, thread), "");
        assert_ne!(
            e.thread(thread).provider_session_id,
            e.thread(&parent).provider_session_id
        );
        // A later process of the fork resumes a conversation without the goal.
        e.ochre.disconnect_session(thread).await.unwrap();
        e.send(thread, "and now?").await;
        assert_eq!(e.last_text(thread), "echo: and now? [resume-at=none]");
    }
    assert_eq!(kept(&e, &goals, &parent), "the release is out");
    assert!(e.thread(&parent).goal.is_some());
    e.send(&parent, "go on").await;
    assert_eq!(e.last_text(&parent), ON);
}

/// The turn's cursor is the reply's, not the acknowledgement's: a fork of the fork starts there.
#[tokio::test]
async fn a_fork_of_the_fork_starts_at_its_reply() {
    let (e, parent, _) = with_goal().await;
    let copy = fork(&e, &parent).await;
    e.send(&copy, "one").await;
    let cursor = e.turns(&copy).pop().unwrap().provider_cursor.unwrap();
    let again = fork(&e, &copy).await;
    e.send(&again, "two").await;
    assert_eq!(
        e.last_text(&again),
        format!("echo: two [resume-at={cursor}]")
    );
}

#[tokio::test]
async fn a_goal_set_in_a_side_chat_is_its_own() {
    let (e, parent, goals) = with_goal().await;
    let side = side_chat(&e, &parent).await;
    e.send(&side, "/goal the question is answered").await;
    let goal = e.thread(&side).goal.unwrap();
    assert_eq!(goal.objective, "the question is answered");
    assert_eq!(kept(&e, &goals, &side), "the question is answered");
    e.send(&side, "/goal clear").await;
    assert_eq!(e.thread(&side).goal, None);
    assert_eq!(kept(&e, &goals, &parent), "the release is out");
    assert_eq!(
        e.thread(&parent).goal.unwrap().objective,
        "the release is out"
    );
}

#[tokio::test]
async fn a_fork_whose_first_start_failed_still_drops_the_goal() {
    let (e, parent, goals) = with_goal().await;
    let copy = fork(&e, &parent).await;
    let own = e.own_folder(&copy).await;
    remove(&own).await;
    e.send(&copy, "after").await;
    assert!(e.thread(&copy).provider_fork, "nothing was branched yet");
    std::fs::create_dir(&own).unwrap();
    e.resume(&copy).await;
    assert!(e.last_text(&copy).starts_with("echo: after"));
    assert_eq!(kept(&e, &goals, &copy), "");
}

#[tokio::test]
async fn a_fork_stopped_while_it_drops_the_goal_forks_again() {
    let (e, parent, goals) = with_goal().await;
    set(&e, "OCHRE_FAKE_CLAUDE_GOAL_DELAY", "60000");
    let side = side_chat(&e, &parent).await;
    e.ochre.send(&side, "first").await.unwrap();
    // The parent's goal and the copy the fork has made of it.
    let deadline = std::time::Instant::now() + WAIT;
    while std::fs::read_dir(&goals).unwrap().count() < 2 {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    e.ochre.interrupt(&side).await.unwrap();
    e.idle(&side).await;
    assert!(e.texts(&side).is_empty());
    let thread = e.thread(&side);
    assert!(thread.provider_fork, "it still has to branch");
    assert_eq!(
        thread.provider_session_id,
        e.thread(&parent).provider_session_id
    );
    set(&e, "OCHRE_FAKE_CLAUDE_GOAL_DELAY", "0");
    e.ochre.disconnect_session(&side).await.unwrap();
    e.send(&side, "second").await;
    let said = e.last_text(&side);
    assert!(
        said.starts_with("echo: You are in a side chat"),
        "the context was not lost: {said}"
    );
    assert_eq!(kept(&e, &goals, &side), "");
}

#[tokio::test]
async fn a_fork_made_before_a_restart_drops_the_goal_after_it() {
    let (e, parent, goals) = with_goal().await;
    let side = side_chat(&e, &parent).await;
    let Env {
        ochre,
        project,
        dirs,
    } = e;
    drop(ochre);
    let e = Env {
        ochre: open(dirs.0.path()).await,
        project,
        dirs,
    };
    assert!(e.thread(&side).provider_fork);
    e.send(&side, "still there?").await;
    answered(&e, &side, "still there?", 0);
    assert_eq!(kept(&e, &goals, &side), "");
}

#[tokio::test]
async fn a_claude_code_without_goals_still_forks() {
    let e = env().await;
    let parent = e.launch("hello").await;
    set(&e, "OCHRE_FAKE_CLAUDE_NO_GOALS", "1");
    let side = side_chat(&e, &parent).await;
    e.send(&side, "a question").await;
    answered(&e, &side, "a question", 0);
}
