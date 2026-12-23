//! T3's code block chrome (`MarkdownCodeBlock`): the language, "Wrap lines" / "Disable line
//! wrap", "Run in terminal" for shell fences and "Copy code", in a header over the code.

use ochre_i18n::t;
use rune::{El, Icon, Tx, col, el, row, text};
use rune_kit::{CodeFrame, Kit};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// The fences T3 offers "Run in terminal" for.
const SHELLS: [&str; 7] = ["sh", "bash", "zsh", "fish", "shell", "powershell", "pwsh"];

/// The command a fence would run, or `None` when running it is not offered: T3 needs a finished
/// shell fence (its last line ends in a newline; rune hands over the code without it, so an open
/// fence is the unfinished one), no trailing continuation and no control or invisible format
/// characters (a bidi override could make the shown command differ from what the terminal gets).
pub(crate) fn runnable(language: Option<&str>, code: &str, open: bool) -> Option<String> {
    let language = language?;
    let command = code.trim();
    if open || !SHELLS.contains(&language) || command.is_empty() || command.ends_with('\\') {
        return None;
    }
    let body = code.strip_suffix('\n').unwrap_or(code);
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
    };
    (!body.chars().any(hidden)).then(|| command.to_owned())
}

fn tool(key: String, icon: &'static Icon, label: String, selected: bool, kit: &Kit) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .size(tap(24.0), tap(24.0))
        .center()
        .radius(kit.radius.sm)
        .focusable(true)
        .hover(kit.c.hover);
    if selected {
        button = button.fill(kit.c.layer_02);
    }
    button.child(glyph(icon, 13.0, kit.c.icon_muted))
}

/// The block with its header: `card` is the code as the renderer drew it.
pub(crate) fn frame(
    card: El,
    block: &CodeFrame<'_>,
    scope: &str,
    can_run: bool,
    copied: Option<&str>,
    kit: &Kit,
) -> El {
    let key = format!("{scope}#{}", block.index);
    let wrapped = block.wrapped;
    let code = block.source.to_owned();
    let language = block.language.unwrap_or("text").to_owned();
    let command = runnable(block.language, block.source, block.open).filter(|_| can_run);
    let wrap_key = key.clone();
    let wrap_label = if wrapped {
        t!("Disable line wrap")
    } else {
        t!("Wrap lines")
    };
    let wrap = tool(
        format!("code-wrap-{key}"),
        &icons::WRAP_TEXT,
        wrap_label,
        wrapped,
        kit,
    )
    .on_press(move |state: &mut AppState| {
        state.chat.wrap_override.insert(wrap_key.clone(), !wrapped);
    });
    let run = command.map(|command| {
        tool(
            format!("code-run-{key}"),
            &icons::PLAY,
            t!("Run in terminal"),
            false,
            kit,
        )
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            state.run_shell_command(command.clone(), tx)
        })
    });
    let copy_key = format!("code-copy-{key}");
    let ticked = copied.is_some_and(|c| c == copy_key);
    let label = if ticked {
        t!("Copied")
    } else {
        t!("Copy code")
    };
    let copy = el()
        .key(copy_key.clone())
        .role("button")
        .label(label.clone())
        .help(label)
        .size(tap(24.0), tap(24.0))
        .center()
        .radius(kit.radius.sm)
        .focusable(true)
        .hover(kit.c.hover)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let text = code.strip_suffix('\n').unwrap_or(&code).to_owned();
            tx.copy(text);
            state.mark_copy_button(copy_key.clone());
        })
        .child(if ticked {
            glyph(&icons::CHECK, 13.0, kit.c.text_accent)
        } else {
            glyph(&icons::COPY, 13.0, kit.c.icon_muted)
        });
    col()
        .w_full()
        .my(10.0)
        .radius(8.0)
        .fill(kit.c.layer_01)
        .border(1.0, kit.c.border_muted)
        .child(
            row()
                .w_full()
                .pt(6.0)
                .pr(6.0)
                .pl(12.0)
                .center_y()
                .justify_between()
                .child(text(language).font(kit.ty.mono).color(kit.c.text_muted))
                .child(
                    row()
                        .gap(2.0)
                        .center_y()
                        .child(wrap)
                        .children(run)
                        .child(copy),
                ),
        )
        .child(card)
}

#[cfg(test)]
mod tests {
    use super::runnable;

    #[test]
    fn only_a_finished_plain_shell_line_runs() {
        assert_eq!(
            runnable(Some("bash"), "cargo test\n", false).as_deref(),
            Some("cargo test")
        );
        assert_eq!(runnable(Some("rust"), "cargo test\n", false), None);
        assert_eq!(
            runnable(Some("bash"), "cargo test", false).as_deref(),
            Some("cargo test")
        );
        assert_eq!(runnable(Some("bash"), "cargo test\n", true), None);
        assert_eq!(runnable(Some("sh"), "ls \\\n", false), None);
        assert_eq!(runnable(Some("sh"), "echo \u{202e}hi\n", false), None);
        assert_eq!(runnable(None, "ls\n", false), None);
    }
}
