//! T3's tool call diff (`DiffPanel` selection kind "tool-call"): the patch one edit call made,
//! opened from the call's row. The agent's own edit input (Claude's `Edit`, `MultiEdit` and
//! `Write`) is what Ochre has of it, so the patch is built from that.

use ochre_core::{Item, ItemKind};
use ochre_engine::git::{FileDiff, FileStatus};
use serde_json::Value;

fn text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

fn lines(source: &str) -> Vec<&str> {
    if source.is_empty() {
        Vec::new()
    } else {
        source
            .strip_suffix('\n')
            .unwrap_or(source)
            .split('\n')
            .collect()
    }
}

fn hunk(old: &str, new: &str, out: &mut String) -> (u64, u64) {
    let (old, new) = (lines(old), lines(new));
    let start = |n: usize| if n == 0 { 0 } else { 1 };
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        start(old.len()),
        old.len(),
        start(new.len()),
        new.len()
    ));
    for line in &old {
        out.push_str(&format!("-{line}\n"));
    }
    for line in &new {
        out.push_str(&format!("+{line}\n"));
    }
    (new.len() as u64, old.len() as u64)
}

/// The files an edit call changed with their patches; empty for any other call.
pub(crate) fn files_of(item: &Item) -> Vec<FileDiff> {
    let ItemKind::ToolCall { name, input, .. } = &item.kind else {
        return Vec::new();
    };
    let Some(path) = text(input, "file_path") else {
        return Vec::new();
    };
    let path = path.replace('\\', "/");
    let mut patch = String::new();
    let (mut additions, mut deletions) = (0, 0);
    let status = match name.as_str() {
        "Write" => {
            let Some(content) = text(input, "content") else {
                return Vec::new();
            };
            patch.push_str(&format!(
                "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n"
            ));
            (additions, _) = hunk("", content, &mut patch);
            FileStatus::Added
        }
        "Edit" | "MultiEdit" => {
            let edits: Vec<(&str, &str)> = match input.get("edits").and_then(Value::as_array) {
                Some(edits) => edits
                    .iter()
                    .filter_map(|e| Some((text(e, "old_string")?, text(e, "new_string")?)))
                    .collect(),
                None => text(input, "old_string")
                    .zip(text(input, "new_string"))
                    .into_iter()
                    .collect(),
            };
            if edits.is_empty() {
                return Vec::new();
            }
            patch.push_str(&format!(
                "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n"
            ));
            for (old, new) in edits {
                let (a, d) = hunk(old, new, &mut patch);
                additions += a;
                deletions += d;
            }
            FileStatus::Modified
        }
        _ => return Vec::new(),
    };
    vec![FileDiff {
        path,
        status,
        previous_path: None,
        additions,
        deletions,
        patch,
    }]
}

/// T3's "Open diff" button under an edit call's counts.
pub(crate) fn open_button(item: &Item, kit: &rune_kit::Kit) -> Option<rune::El> {
    let files = files_of(item);
    if files.is_empty() {
        return None;
    }
    let (additions, deletions) = files
        .iter()
        .fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
    let id = item.id.clone();
    let (add, del) = crate::theme::diff_colors(kit);
    Some(
        rune::row()
            .gap(8.0)
            .pt(6.0)
            .center_y()
            .child(
                rune::text(format!("+{additions}"))
                    .font(kit.ty.small)
                    .color(add),
            )
            .child(
                rune::text(format!("\u{2212}{deletions}"))
                    .font(kit.ty.small)
                    .color(del),
            )
            .child(
                rune_kit::Button::new(ochre_i18n::jsx!("Open diff"))
                    .variant(rune_kit::ButtonVariant::Outline)
                    .control_size(rune_kit::ControlSize::Small)
                    .on_press_tx(move |state: &mut crate::app::AppState, tx: &mut rune::Tx| {
                        state.open_tool_diff(id.clone(), tx)
                    })
                    .build(kit)
                    .key(format!("tool-open-diff-{}", item.id)),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ochre_core::{ItemId, ThreadId, TurnId};
    use serde_json::json;

    fn call(name: &str, input: Value) -> Item {
        Item {
            id: ItemId::new(),
            thread_id: ThreadId::new(),
            turn_id: TurnId::new(),
            kind: ItemKind::ToolCall {
                call_id: "c".into(),
                name: name.into(),
                input,
                output: None,
                is_error: false,
            },
            created_at: 0,
        }
    }

    #[test]
    fn an_edit_becomes_one_hunk() {
        let files = files_of(&call(
            "Edit",
            json!({"file_path": "src\\a.rs", "old_string": "a\nb", "new_string": "a\nc\nd"}),
        ));
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].additions, files[0].deletions), (3, 2));
        assert!(
            files[0]
                .patch
                .contains("@@ -1,2 +1,3 @@\n-a\n-b\n+a\n+c\n+d\n")
        );
        assert_eq!(files[0].path, "src/a.rs");
    }

    #[test]
    fn a_write_is_a_new_file_and_other_calls_have_no_patch() {
        let files = files_of(&call(
            "Write",
            json!({"file_path": "n.txt", "content": "x\ny\n"}),
        ));
        assert_eq!(files[0].status, FileStatus::Added);
        assert_eq!(files[0].additions, 2);
        assert!(files_of(&call("Bash", json!({"command": "ls"}))).is_empty());
    }
}
