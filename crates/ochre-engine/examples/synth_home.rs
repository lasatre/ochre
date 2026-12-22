//! Writes a large synthetic Ochre home for start-up measurements (Phase 7.3, S33).
//!
//!   cargo run -p ochre-engine --example synth_home -- <dir> [projects] [threads] [items-per-thread] [themes]
//!
//! The home holds `projects` projects (empty folders under `<dir>/repos`), `threads` threads
//! spread over them, `items-per-thread` finished items in each (five to a turn), a settings
//! file and a library of custom themes. Nothing else is needed to start an owner on it:
//! `OCHRE_HOME=<dir>/home ochre serve`. Delete the folder afterwards.

use ochre_core::{
    Command, Event, Item, ItemId, ItemKind, PermissionMode, ProjectId, ProviderKind, State,
    ThreadId, Turn, TurnId, TurnStatus, decide,
};
use ochre_engine::store::Store;

fn text(seed: usize, words: usize) -> String {
    const WORDS: [&str; 12] = [
        "refactor", "the", "client", "link", "so", "a", "replica", "keeps", "every", "thread",
        "summary", "current",
    ];
    (0..words)
        .map(|i| WORDS[(seed + i * 7) % WORDS.len()])
        .collect::<Vec<_>>()
        .join(" ")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = std::path::PathBuf::from(
        args.first()
            .expect("usage: synth_home <dir> [projects] [threads] [items]"),
    );
    let number =
        |at: usize, default: usize| args.get(at).and_then(|a| a.parse().ok()).unwrap_or(default);
    let (projects, threads, items, themes) = (
        number(1, 40),
        number(2, 2000),
        number(3, 100),
        number(4, 50),
    );
    let home = dir.join("home");
    std::fs::create_dir_all(&home).expect("home");
    let mut store = Store::open(&home.join("ochre.sqlite")).expect("store");
    let now: i64 = 1_797_000_000_000;
    let day = 86_400_000;

    let mut template = State::default();
    let mut ids = Vec::new();
    for p in 0..projects {
        let root = dir.join("repos").join(format!("project-{p:03}"));
        std::fs::create_dir_all(&root).expect("project folder");
        let project_id = ProjectId::new();
        let d = decide(
            &template,
            &Command::CreateProject {
                project_id: project_id.clone(),
                name: format!("project-{p:03}"),
                root: root.to_string_lossy().replace('\\', "/"),
            },
            now - 120 * day,
        )
        .expect("project");
        store.commit(now, &d.events, &[]).expect("commit");
        d.events.iter().for_each(|e| template.apply(e));
        ids.push(project_id);
    }

    // One thread with one finished turn is the pattern every other is copied from.
    let thread_id = ThreadId::new();
    let turn_id = TurnId::new();
    let item_id = ItemId::new();
    let mut pattern = template.clone();
    for command in [
        Command::CreateThread {
            thread_id: thread_id.clone(),
            project_id: ids[0].clone(),
            title: "pattern".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            permission_mode: PermissionMode::Supervised,
            worktree: None,
            model_options: Default::default(),
            delegated_from: None,
            group: None,
        },
        Command::SendMessage {
            thread_id: thread_id.clone(),
            turn_id: turn_id.clone(),
            item_id: item_id.clone(),
            text: "pattern".into(),
            scheduled_task_id: None,
            notification: None,
            selection: None,
            output_schema: None,
        },
    ] {
        let d = decide(&pattern, &command, now).expect("pattern");
        d.events.iter().for_each(|e| pattern.apply(e));
    }
    let thread_pattern = pattern.threads[&thread_id].clone();
    let turn_pattern: Turn = pattern.turns[&turn_id].clone();

    let per_turn = 5;
    let mut written = 0usize;
    for t in 0..threads {
        let mut events = Vec::new();
        let mut thread = thread_pattern.clone();
        thread.id = ThreadId::new();
        thread.project_id = ids[t % projects].clone();
        thread.title = format!("Thread {t}: {}", text(t, 5));
        events.push(Event::ThreadUpserted {
            thread: thread.clone(),
        });
        let mut made = 0;
        let mut turn_no = 0;
        while made < items {
            let at = now - (threads - t) as i64 * 60_000 + turn_no as i64 * 1_000;
            let mut turn = turn_pattern.clone();
            turn.id = TurnId::new();
            turn.thread_id = thread.id.clone();
            turn.status = TurnStatus::Completed;
            turn.created_at = at;
            turn.started_at = Some(at);
            turn.ended_at = Some(at + 900);
            turn.checkpoint_before = None;
            turn.checkpoint_after = None;
            let turn_id = turn.id.clone();
            events.push(Event::TurnUpserted { turn });
            for k in 0..per_turn.min(items - made) {
                let seed = t * 31 + turn_no * 5 + k;
                let kind = match k {
                    0 => ItemKind::UserMessage {
                        text: text(seed, 30),
                    },
                    1 => ItemKind::Reasoning {
                        text: text(seed, 50),
                    },
                    2 => ItemKind::ToolCall {
                        call_id: format!("call-{t}-{turn_no}"),
                        name: "Read".into(),
                        input: serde_json::json!({ "file_path": format!("src/file-{}.rs", seed % 97) }),
                        output: Some(text(seed, 80)),
                        is_error: false,
                    },
                    3 => ItemKind::ToolCall {
                        call_id: format!("call-{t}-{turn_no}-b"),
                        name: "Bash".into(),
                        input: serde_json::json!({ "command": "cargo test" }),
                        output: Some(text(seed, 40)),
                        is_error: false,
                    },
                    _ => ItemKind::AssistantText {
                        text: text(seed, 90),
                    },
                };
                events.push(Event::ItemUpserted {
                    item: Item {
                        id: ItemId::new(),
                        thread_id: thread.id.clone(),
                        turn_id: turn_id.clone(),
                        kind,
                        created_at: at + k as i64 * 10,
                    },
                });
                made += 1;
                written += 1;
            }
            turn_no += 1;
        }
        store.commit(now, &events, &[]).expect("commit thread");
    }

    // Settings and a theme library the size a heavy user might have.
    let settings = ochre_wire::settings::Settings::default();
    std::fs::write(
        home.join("settings.json"),
        serde_json::to_string_pretty(&settings).expect("settings"),
    )
    .expect("write settings");
    let base = ochre_wire::themes::built_in();
    let library: Vec<serde_json::Value> = (0..themes)
        .map(|n| {
            let mut theme = base[n % base.len()].clone();
            theme.id = format!("synthetic-{n}");
            theme.label = format!("Synthetic {n}");
            theme.built_in = false;
            ochre_wire::themes::to_file(&theme)
        })
        .collect();
    std::fs::write(
        home.join("themes.json"),
        serde_json::to_string(&library).expect("themes"),
    )
    .expect("write themes");
    println!(
        "wrote {projects} projects, {threads} threads, {written} items under {}",
        home.display()
    );
}
