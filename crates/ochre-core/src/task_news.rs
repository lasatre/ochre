//! News of a delegated task for the agent that started it: the words the agent reads, and what the
//! chat shows of them instead (T3's `delegated_task` notifications).

use crate::model::{Notification, NotifiedTask, RequestId, ThreadId};

pub const QUESTION: &str = "question";
const STATUSES: [&str; 4] = ["completed", "failed", "cancelled", "interrupted"];

/// What the parent's agent reads when a task ended with `status`.
pub fn result_text(child: &ThreadId, title: &str, status: &str, result: &str) -> String {
    format!("Delegated task {child} ({title}) in child thread {child} [{status}]:\n{result}")
}

/// What the parent's agent reads when a task cannot go on without an answer.
pub fn question_text(child: &ThreadId, request: &RequestId) -> String {
    format!(
        "Delegated task {child} is blocked on a question and cannot continue until it is answered. Read it with request_list, thread_id {child}, request {request}. Answer it with request_respond when the answer follows from the task or the user's instructions; otherwise ask the user, then answer it. If it is no longer pending, it was answered or dismissed."
    )
}

/// `outcome` is the task's status, or [`QUESTION`].
pub fn notification(child: &ThreadId, title: &str, outcome: &str) -> Notification {
    let verb = match outcome {
        QUESTION => "has a question",
        "failed" => "failed",
        "cancelled" | "interrupted" => "stopped",
        _ => "finished",
    };
    let label = label(title);
    let named = if label.is_empty() {
        String::new()
    } else {
        format!(" \"{label}\"")
    };
    Notification {
        outcome: outcome.to_owned(),
        summary: format!("Delegated task{named} {verb}"),
        pull_requests: Vec::new(),
        task: Some(NotifiedTask {
            thread_id: child.clone(),
            title: title.to_owned(),
        }),
    }
}

/// T3's `reportLabel`.
fn label(title: &str) -> String {
    const MAX: usize = 80;
    let line = title.trim().lines().next().unwrap_or_default().trim();
    if line.chars().count() <= MAX {
        return line.to_owned();
    }
    let cut: String = line.chars().take(MAX - 1).collect();
    format!("{cut}…")
}

/// The news in a message stored before turns said what they are, by its exact words.
pub fn recognise(text: &str) -> Option<Notification> {
    let rest = text.strip_prefix("Delegated task ")?;
    let id = rest.get(..36).filter(|id| is_id(id))?;
    let child = ThreadId::from(id);
    let rest = &rest[36..];
    let asks = format!(
        " is blocked on a question and cannot continue until it is answered. Read it with request_list, thread_id {id}, request "
    );
    if rest.starts_with(&asks) {
        return Some(notification(&child, "", QUESTION));
    }
    let (title, rest) = rest
        .strip_prefix(" (")?
        .split_once(&format!(") in child thread {id} ["))?;
    let (status, _) = rest.split_once("]:\n")?;
    STATUSES
        .contains(&status)
        .then(|| notification(&child, title, status))
}

/// What the task said, without the line that names it.
pub fn result_of(text: &str) -> Option<&str> {
    let (head, result) = text.split_once("]:\n")?;
    (head.starts_with("Delegated task ") && head.contains(" in child thread ")).then_some(result)
}

fn is_id(id: &str) -> bool {
    id.bytes().enumerate().all(|(at, b)| match at {
        8 | 13 | 18 | 23 => b == b'-',
        _ => b.is_ascii_hexdigit() && !b.is_ascii_uppercase(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD: &str = "01a2a9e4-89c6-709e-8be3-05716bb3b971";

    #[test]
    fn the_agent_reads_what_it_always_read() {
        let child = ThreadId::from(CHILD);
        assert_eq!(
            result_text(&child, "Fix it (soon)", "completed", "Done."),
            "Delegated task 01a2a9e4-89c6-709e-8be3-05716bb3b971 (Fix it (soon)) in child thread 01a2a9e4-89c6-709e-8be3-05716bb3b971 [completed]:\nDone."
        );
        assert_eq!(
            question_text(&child, &RequestId::from("r1")),
            "Delegated task 01a2a9e4-89c6-709e-8be3-05716bb3b971 is blocked on a question and cannot continue until it is answered. Read it with request_list, thread_id 01a2a9e4-89c6-709e-8be3-05716bb3b971, request r1. Answer it with request_respond when the answer follows from the task or the user's instructions; otherwise ask the user, then answer it. If it is no longer pending, it was answered or dismissed."
        );
    }

    #[test]
    fn stored_news_is_known_by_its_exact_words_only() {
        let child = ThreadId::from(CHILD);
        for status in STATUSES {
            let text = result_text(&child, "Fix it (soon)", status, "a\nb]:\nc");
            assert_eq!(
                recognise(&text),
                Some(notification(&child, "Fix it (soon)", status))
            );
            assert_eq!(result_of(&text), Some("a\nb]:\nc"));
        }
        let asks = question_text(&child, &RequestId::from("r1"));
        assert_eq!(recognise(&asks), Some(notification(&child, "", QUESTION)));

        let result = result_text(&child, "Fix it", "completed", "Done.");
        let other = result.replacen(CHILD, "01a2a9e4-89c6-709e-8be3-05716bb3b972", 1);
        for text in [
            "Delegated task results are wrong, please look".to_owned(),
            format!("Why did this come? {result}"),
            other,
            result.replace("[completed]", "[odd]"),
            result.replace(CHILD, "t1"),
            format!("Delegated task {CHILD} is blocked on a question, why?"),
            "Delegated task ééééééééééééééééééééééé".to_owned(),
        ] {
            assert_eq!(recognise(&text), None, "{text}");
        }
    }

    #[test]
    fn a_notification_stored_without_a_task_still_loads() {
        let old = r#"{"outcome":"updated","summary":"Checks passed"}"#;
        let loaded: Notification = serde_json::from_str(old).expect("loads");
        assert_eq!(loaded.task, None);
        assert!(
            !serde_json::to_string(&loaded)
                .expect("saves")
                .contains("task")
        );
        assert_eq!(
            notification(&ThreadId::from(CHILD), "Fix it", "failed").summary,
            "Delegated task \"Fix it\" failed"
        );
    }
}
