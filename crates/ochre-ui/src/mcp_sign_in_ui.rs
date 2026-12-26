//! The row of an MCP server the thread's agent needs a sign-in for (T3's `mcpSignIn` notice and
//! its `McpSignInAction`). The agent takes the browser's answer itself, on the host's computer.

use ochre_core::{Item, McpSignInStatus};
use ochre_i18n::{jsx, t};
use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::fanout::ToastAction;
use crate::icons;
use crate::view::glyph;

pub(crate) fn notice_row(item: &Item, server: &str, status: &McpSignInStatus, kit: &Kit) -> El {
    let message = match status {
        McpSignInStatus::Failed { message } => message.clone(),
        _ => format!("Sign in to {server} in Ochre for the agent to use it."),
    };
    let action = if *status == McpSignInStatus::SignedIn {
        text(t!("Signed in"))
            .key(format!("mcp-signed-in-{}", item.id))
            .font(kit.ty.small)
            .color(kit.c.success.fg)
    } else {
        let (thread, name) = (item.thread_id.clone(), server.to_owned());
        Button::new(t!("Sign in"))
            .control_size(ControlSize::Mini)
            .variant(ButtonVariant::Outline)
            .on_press_tx(move |state: &mut AppState, _: &mut Tx| {
                state.sign_in_to_mcp(thread.clone(), name.clone())
            })
            .build(kit)
            .key(format!("mcp-sign-in-{}", item.id))
            .label(t!("Sign in to {server}", server = server))
    };
    let signed_in = *status == McpSignInStatus::SignedIn;
    col()
        .key(item.id.to_string())
        .w_full()
        .gap(4.0)
        .py(4.0)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(glyph(&icons::ALERT, 12.0, kit.c.text_muted))
                .child(
                    text(format!("MCP server {server} needs a sign-in"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_muted)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(action),
        )
        .children((!signed_in).then(|| {
            text(message)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap()
        }))
}

impl AppState {
    fn sign_in_to_mcp(&mut self, thread: ochre_core::ThreadId, server: String) {
        let (client, name) = (self.client.clone(), server.clone());
        self.ask_with_tx(
            async move { client.mcp_sign_in(&thread, &server).await },
            move |state, tx, page| {
                let problem = match page {
                    // The machine answers when it likes: the click that opens a page of its
                    // choosing is one that shows the address.
                    Ok(Some(url)) if state.platform.paired() => {
                        state.toast_with(
                            format!("MCP server {name} needs a sign-in"),
                            Some(url.clone()),
                            false,
                            vec![(jsx!("Open browser"), ToastAction::OpenLink(url))],
                        );
                        None
                    }
                    Ok(Some(url)) => state.try_host_url(&url, tx).err(),
                    // The row follows when the agent says it is connected.
                    Ok(None) => None,
                    Err(e) => Some(e.to_string()),
                };
                if let Some(problem) = problem {
                    state.error = Some(problem);
                }
            },
        );
    }
}
