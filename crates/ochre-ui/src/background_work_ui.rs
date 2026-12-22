//! What an idle thread's agent left running, above the composer with a Stop (T3's
//! `backgroundWorkNowItems`): Codex's subagents and commands, which go on after their turn.

use ochre_core::{ItemKind, ProviderKind, ThreadActivity};
use ochre_i18n::{jsx, t};
use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

/// The names of what goes on, subagents first.
fn running(state: &AppState) -> Vec<String> {
    let Some(thread) = state.view() else {
        return vec![];
    };
    if thread.summary.activity != ThreadActivity::Idle
        || thread.summary.thread.provider != ProviderKind::Codex
    {
        return vec![];
    }
    let me = &thread.summary.thread.id;
    let subagents = state
        .threads
        .iter()
        .filter(|s| {
            s.thread
                .provider_subagent
                .as_ref()
                .is_some_and(|p| &p.parent_thread_id == me)
                && s.activity != ThreadActivity::Idle
        })
        .map(|s| s.thread.title.clone());
    let commands = thread
        .items
        .iter()
        .filter(|i| i.kind.runs_in_background())
        .filter_map(|i| match &i.kind {
            ItemKind::ToolCall { input, .. } => {
                let command = input["command"].as_str()?;
                Some(command.lines().next().unwrap_or_default().to_owned())
            }
            _ => None,
        });
    subagents.chain(commands).collect()
}

pub(crate) fn banner(state: &AppState, kit: &Kit) -> Option<El> {
    let names = running(state);
    let (title, detail) = match names.as_slice() {
        [] => return None,
        [only] => (t!("Running · {label}", label = only.as_str()), None),
        _ => (t!("Background work"), Some(names.join(", "))),
    };
    Some(
        row()
            .key("background-work")
            .role("status")
            .label(title.clone())
            .w_full()
            .min_h(32.0)
            .px(4.0)
            .gap(8.0)
            .center_y()
            .child(glyph(&icons::TERMINAL, 14.0, kit.c.icon_muted))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(
                        text(title)
                            .font(kit.ty.small_medium)
                            .color(kit.c.text_base)
                            .truncate(),
                    )
                    .children(detail.map(|names| {
                        text(names)
                            .font(kit.ty.small)
                            .color(kit.c.text_muted)
                            .truncate()
                    })),
            )
            .child(
                Button::new(jsx!("Stop"))
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .on_press(|state: &mut AppState| state.interrupt())
                    .build(kit)
                    .key("stop-background-work"),
            ),
    )
}
