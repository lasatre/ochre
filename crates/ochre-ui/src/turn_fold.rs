//! Which replies a finished turn keeps in view beside its last one, under "Worked for…" (T3's
//! `turnFoldReplies.ts`). A settled turn folds its narration away, but an answer that only a tool
//! call and "Done." followed, or that a steer or a question interrupted, still has to be read.

use std::sync::LazyLock;

use fancy_regex::Regex;

/// One entry of a turn, reduced to what decides which replies stay.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Entry<'a> {
    Reply(&'a str),
    /// What `send_to_user` showed: always in view, and no answer of its own.
    Notice,
    Steer,
    /// A question tool with the user's answer.
    Answered,
    /// A card that waited for the user.
    Pause,
    Reasoning,
    Work(&'a str),
}

macro_rules! regex {
    ($name:ident, $source:expr) => {
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($source).expect("a valid pattern"));
    };
}

regex!(
    INTERIM,
    r"(?i)^(?:now )?(?:let me|i(?:['’]ll| will| am|['’]m) (?:now |going to )?(?:check|read|look|inspect|run|search|edit|update|fix|test|verify|start|open|create|write|build|investigate|fetch|pull|push|commit|wait|watch|review|compare|trace|find|grep|scan|query|continue|proceed|try|clean|kill|stop)|i(?:['’]m| am) (?:now |still |currently )?(?:checking|reading|looking|inspecting|running|searching|editing|updating|fixing|testing|verifying|starting|opening|creating|writing|building|investigating|fetching|pulling|pushing|committing|waiting|watching|reviewing|comparing|tracing|finding|grepping|scanning|querying|continuing|proceeding|trying|cleaning|killing|stopping))\b"
);
regex!(
    ANSWER_OPENER,
    r"(?i)^(?:now )?let me\s+(?:just |briefly )?(?:take a (?:moment|second) to )?(?:know|be (?:clear|honest|direct|upfront|explicit)|summari[sz]e|explain|clarify|recap|answer|restate|reiterate)\b"
);
regex!(RICH_STRUCTURE, r"(?m)(?:^#{1,6}\s+\S|^```|^\|.+\|\s*$)");
regex!(LIST_ITEM, r"(?m)^\s*(?:[-*+]|\d+\.)\s+\S");
regex!(
    QUESTION_TOOL,
    r"(?i)(?:^|[\s._:/-]|__)(?:askuserquestion|ask_question)$"
);
regex!(
    PAUSE_TOOL,
    r"(?i)(?:^|[\s._:/-]|__)(?:askuserquestion|ask_question|request_secret)$"
);
// Tools an agent calls to wait or tidy up after it has already answered. The names without T3's
// prefix are Ochre's own.
regex!(
    HOUSEKEEPING_TOOL,
    r"(?i)(?:^|[._:/-]|__)(?:watch_pull_request|unwatch_pull_request|link_pull_requests?|link_issue|(?:t3_)?background_wait|taskstop|manage_task|(?:t3_)?preview_close|device_close|(?:t3_)?thread_organize)$"
);

// What an agent calls before it answers and rests until its background work is done. More of the
// same turn follows, where T3 starts a run of its own and so folds the answer nowhere.
regex!(WAIT_TOOL, r"(?i)(?:^|[._:/-]|__)(?:t3_)?background_wait$");

const MAX_HOUSEKEEPING_TOOLS: usize = 4;
/// A long answer stays across one real tool call before the sign-off, e.g. a notes edit.
const MAX_WORK_AFTER_LONG_ANSWER: usize = 1;
const MIN_ANSWER_LENGTH: usize = 180;
const LONG_ANSWER_LENGTH: usize = 400;

fn matches(pattern: &Regex, text: &str) -> bool {
    pattern.is_match(text).unwrap_or(false)
}

/// A tool that asks the user a question.
pub(crate) fn is_question(tool: &str) -> bool {
    matches(&QUESTION_TOOL, tool)
}

fn length(text: &str) -> usize {
    text.chars().count()
}

fn list_items(text: &str) -> usize {
    LIST_ITEM.find_iter(text).filter(Result::is_ok).count()
}

/// A progress note such as "Let me check" rather than an answer.
fn is_short_interim(text: &str) -> bool {
    length(text) < 320
        && !text.contains("\n\n")
        && !matches(&RICH_STRUCTURE, text)
        && list_items(text) == 0
        && matches(&INTERIM, text)
        && !matches(&ANSWER_OPENER, text)
}

/// A short sign-off with no headings, code, tables or real list.
fn is_thin(text: &str) -> bool {
    length(text) <= 260 && !matches(&RICH_STRUCTURE, text) && list_items(text) < 2
}

fn is_substantive(text: &str) -> bool {
    length(text) >= 120 && !is_short_interim(text)
}

/// The reply reached by walking back from `index` past reasoning and whatever `skip` accepts.
fn reply_before<'a>(
    entries: &[Entry<'a>],
    index: usize,
    mut skip: impl FnMut(Entry<'a>) -> bool,
) -> Option<(usize, &'a str)> {
    for (at, entry) in entries[..index].iter().enumerate().rev() {
        if matches!(entry, Entry::Reasoning) || skip(*entry) {
            continue;
        }
        return match entry {
            Entry::Reply(text) => Some((at, text.trim())),
            _ => None,
        };
    }
    None
}

/// The answer an agent gave as it began to wait at `index`, not far past the call.
fn answer_while_waiting(entries: &[Entry], index: usize) -> Option<usize> {
    let mut work = 0;
    for (at, entry) in entries.iter().enumerate().skip(index + 1) {
        match entry {
            Entry::Reply(text) if is_substantive(text.trim()) => return Some(at),
            Entry::Steer | Entry::Answered | Entry::Pause => return None,
            Entry::Work(_) => {
                work += 1;
                if work > MAX_HOUSEKEEPING_TOOLS {
                    return None;
                }
            }
            Entry::Reply(_) | Entry::Notice | Entry::Reasoning => {}
        }
    }
    None
}

/// The replies (by index) a folded turn keeps in view besides its last one.
pub(crate) fn retained(entries: &[Entry]) -> Vec<usize> {
    let mut kept = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        match entry {
            Entry::Work(name) if matches(&WAIT_TOOL, name) => {
                kept.extend(answer_while_waiting(entries, index));
            }
            Entry::Answered => {
                let reply = reply_before(entries, index, |e| match e {
                    Entry::Notice => true,
                    Entry::Work(name) => matches(&QUESTION_TOOL, name),
                    _ => false,
                });
                kept.extend(reply.map(|(at, _)| at));
            }
            Entry::Steer => {
                let mut crossed = false;
                let reply = reply_before(entries, index, |e| {
                    let pause = match e {
                        Entry::Notice => return true,
                        Entry::Pause | Entry::Answered => true,
                        Entry::Work(name) => matches(&PAUSE_TOOL, name),
                        _ => false,
                    };
                    crossed |= pause;
                    pause
                });
                if let Some((at, text)) = reply
                    && (crossed || is_substantive(text))
                {
                    kept.push(at);
                }
            }
            _ => {}
        }
    }
    let Some((last, sign_off)) =
        entries
            .iter()
            .enumerate()
            .rev()
            .find_map(|(at, entry)| match entry {
                Entry::Reply(text) => Some((at, text.trim())),
                _ => None,
            })
    else {
        return kept;
    };
    if !is_thin(sign_off) {
        return kept;
    }
    let (mut housekeeping, mut work) = (0, 0);
    let answer = reply_before(entries, last, |e| match e {
        Entry::Notice => true,
        Entry::Reply(text) => length(text.trim()) < MIN_ANSWER_LENGTH,
        Entry::Work(name) if matches(&HOUSEKEEPING_TOOL, name) => {
            housekeeping += 1;
            housekeeping <= MAX_HOUSEKEEPING_TOOLS
        }
        Entry::Work(_) => {
            work += 1;
            work <= MAX_WORK_AFTER_LONG_ANSWER
        }
        _ => false,
    });
    if let Some((at, text)) = answer
        && (work == 0 || length(text) >= LONG_ANSWER_LENGTH)
        && length(text) * 2 >= length(sign_off) * 3
        && !is_short_interim(text)
    {
        kept.push(at);
    }
    kept
}

/// The replies (by index) that answered a steer and were followed by another reply: what Zen
/// keeps of a turn besides its answer.
pub(crate) fn steer_answers(entries: &[Entry]) -> Vec<usize> {
    let mut kept = Vec::new();
    let mut awaiting = false;
    let mut candidate = None;
    for (index, entry) in entries.iter().enumerate() {
        match entry {
            Entry::Reasoning | Entry::Notice => continue,
            Entry::Reply(_) => {
                kept.extend(candidate.take());
                if std::mem::take(&mut awaiting) {
                    candidate = Some(index);
                }
            }
            Entry::Steer => {
                candidate = None;
                awaiting = true;
            }
            _ => candidate = None,
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::Entry::*;
    use super::*;

    const ANSWER: &str = "Closed #25391, #24213, and #16016 as fixed, plus #16252 since it no longer occurs, each with a reason comment; #25623 was already closed, and #25632 is now updated with main merged in at 0a511f7.";
    const WATCH: Entry = Work("mcp__ochre__watch_pull_request");
    const EDIT: Entry = Work("Edit");

    fn signed_off(entries: &[Entry]) -> Vec<usize> {
        let mut all = entries.to_vec();
        all.push(Reply("Watching #25632."));
        retained(&all)
    }

    #[test]
    fn the_reply_before_an_answered_question_stays() {
        let entries = [
            Reply("Checking the codebase."),
            EDIT,
            Reply("The pin icon is just the hover button on the highlighted row."),
            Reasoning,
            Work("AskUserQuestion"),
            Answered,
            EDIT,
            Reply("Sol round 2 is running."),
        ];
        assert_eq!(retained(&entries), [2]);
    }

    #[test]
    fn an_answer_stays_when_only_housekeeping_follows_it() {
        assert_eq!(signed_off(&[Reply(ANSWER), WATCH]), [0]);
        assert_eq!(signed_off(&[Reply(ANSWER), Reasoning]), [0]);
        assert_eq!(
            signed_off(&[Reply(ANSWER), WATCH, Reply("The watch is on.")]),
            [0]
        );
        for opener in [
            "Let me know if you want changes.",
            "Now I'm confident the fix is right.",
        ] {
            let text = format!("{opener} {ANSWER}");
            assert_eq!(signed_off(&[Reply(&text), WATCH]), [0], "{opener}");
        }
        let findings = format!(
            "I'm reviewing the diff. Findings:\n\n- **Finding 1:** {ANSWER}\n- **Finding 2:** {ANSWER}"
        );
        assert_eq!(signed_off(&[Reply(&findings), WATCH]), [0]);
        let narration = format!("Let me check {ANSWER}");
        assert!(signed_off(&[Reply(&narration), WATCH]).is_empty());
        assert!(signed_off(&[Reply(ANSWER), WATCH, WATCH, WATCH, WATCH, WATCH]).is_empty());
    }

    #[test]
    fn the_answer_given_while_waiting_stays_whatever_follows() {
        let wait = Work("mcp__ochre__background_wait");
        let later = format!("{ANSWER} {ANSWER}");
        let entries = [
            EDIT,
            wait,
            EDIT,
            Reply(ANSWER),
            EDIT,
            EDIT,
            EDIT,
            Work(""),
            Reply(&later),
        ];
        assert_eq!(retained(&entries), [3]);
        assert!(retained(&[wait, Reply("Waiting."), Reply(&later)]) == [2]);
        assert!(retained(&[EDIT, Reply(ANSWER), EDIT, EDIT, Reply(&later)]).is_empty());
    }

    #[test]
    fn a_long_answer_stays_across_one_tool_call() {
        let long = format!("## Findings\n\n- {ANSWER}\n- {ANSWER}");
        assert_eq!(signed_off(&[Reply(&long), EDIT]), [0]);
        assert_eq!(signed_off(&[Reply(&"x".repeat(400)), EDIT]), [0]);
        assert!(signed_off(&[Reply(&long), EDIT, EDIT]).is_empty());
        assert!(signed_off(&[Reply(ANSWER), EDIT]).is_empty());
    }

    #[test]
    fn a_reply_a_steer_followed_stays_when_it_says_something() {
        assert_eq!(retained(&[Reply(ANSWER), Steer, EDIT, Reply("Done.")]), [0]);
        assert!(retained(&[Reply("On it."), Steer, EDIT, EDIT, Reply("Done.")]).is_empty());
        // Whatever its length, the reply before a card the user answered with a steer stays.
        assert_eq!(
            retained(&[
                Reply("Which one?"),
                Pause,
                Steer,
                EDIT,
                EDIT,
                Reply("Done.")
            ]),
            [0]
        );
    }

    #[test]
    fn a_steers_own_answer_is_found_when_another_reply_follows() {
        let entries = [Steer, Notice, Reply("Handled steer."), Reply("All set.")];
        assert_eq!(steer_answers(&entries), [2]);
        assert!(steer_answers(&[Steer, Reply("a"), EDIT, Reply("b")]).is_empty());
    }
}
