//! T3's "Use T3 Code in another app (MCP)" dialog (`UseInAnotherAppDialog.tsx`), for Ochre's own
//! MCP server: the command or URL each kind of client needs, to copy. T3's hosted-app handoffs
//! need T3 Connect, which Ochre does not have.

use crate::dialog::Dialog;
use ochre_i18n::{jsx, t};
use rune::{Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit, SegmentedControl};

use crate::app::AppState;

#[derive(Default)]
pub(crate) struct McpUse {
    pub(crate) open: bool,
    client: usize,
}

const CLIENTS: [&str; 4] = ["Claude Code", "Codex", "Cursor", "By URL"];

impl AppState {
    pub(crate) fn open_mcp_use(&mut self) {
        self.extra.mcp_use.open = true;
    }
}

/// What to copy for client `index`: a heading line, then each line to copy.
fn snippets(index: usize, url: Option<&str>) -> Vec<(String, String)> {
    match index {
        0 => vec![(
            t!("Run this in a terminal"),
            "claude mcp add ochre -- ochre mcp".to_owned(),
        )],
        1 => vec![(
            t!("Run this in a terminal"),
            "codex mcp add ochre -- ochre mcp".to_owned(),
        )],
        2 => vec![(
            t!("Add this to the app's MCP servers"),
            "{\n  \"mcpServers\": {\n    \"ochre\": { \"command\": \"ochre\", \"args\": [\"mcp\"] }\n  }\n}"
                .to_owned(),
        )],
        _ => match url {
            Some(url) => vec![
                (t!("URL"), url.to_owned()),
                (
                    t!("Header"),
                    "Authorization: Bearer <token from endpoint.json>".to_owned(),
                ),
            ],
            None => Vec::new(),
        },
    }
}

pub(crate) fn dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<rune::El>) {
    let d = &state.extra.mcp_use;
    if !d.open {
        return;
    }
    let url = state.endpoint.as_ref().map(|e| e.url.clone());
    let mut body = col().w_full().padding(16.0).pt(0.0).gap(12.0).child(
        SegmentedControl::new(&CLIENTS.map(str::to_owned), Some(d.client))
            .label(t!("App"))
            .fit()
            .on_pick(|state: &mut AppState, i, _| state.extra.mcp_use.client = i)
            .build(kit),
    );
    let lines = snippets(d.client, url.as_deref());
    if lines.is_empty() {
        body = body.child(
            text(t!(
                "Not written yet; it appears once this Ochre owns its data folder."
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted),
        );
    }
    for (index, (label, value)) in lines.into_iter().enumerate() {
        let copied = value.clone();
        body = body.child(
            col()
                .w_full()
                .gap(4.0)
                .child(text(label).font(kit.ty.small).color(kit.c.text_muted))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .items_start()
                        .radius(kit.radius.md)
                        .fill(kit.c.layer_02)
                        .border(1.0, kit.c.border_muted)
                        .padding(10.0)
                        .child(
                            text(value)
                                .font(kit.ty.mono)
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .wrap(),
                        )
                        .child(
                            Button::new(t!("Copy"))
                                .variant(ButtonVariant::Outline)
                                .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                                    tx.copy(copied.clone());
                                })
                                .build(kit)
                                .key(format!("mcp-use-copy-{index}")),
                        ),
                ),
        );
    }
    body = body.child(
        row().w_full().pt(8.0).justify_end().child(
            Button::new(jsx!("Done"))
                .on_press(|state: &mut AppState| state.extra.mcp_use.open = false)
                .build(kit),
        ),
    );
    Dialog::new("mcp-use", t!("Use Ochre in another app (MCP)"))
        .description(t!(
            "Point an MCP client at Ochre so it can start and follow threads."
        ))
        .width(560.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.extra.mcp_use.open = false)
        .child(body)
        .build(kit, overlays);
}
