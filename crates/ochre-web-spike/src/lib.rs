//! Spike for ADR-031: the smallest rune view that links rune-kit's Markdown (with Mermaid and
//! math), `ochre-core` and `ochre-i18n` for `wasm32-unknown-unknown`.
//! Build: `cargo build -p ochre-web-spike --lib --target wasm32-unknown-unknown`.

use rune::tok::{self, type_};
use rune::{AppSpec, Cx, El, col, text};
use rune_kit::{Kit, Markdown};

/// Touches `image`, `resvg` and `ochre-i18n` so they are linked, not just resolved.
fn linked() -> usize {
    let png = image::load_from_memory(&[]).is_err();
    let svg = resvg::usvg::Tree::from_data(b"", &resvg::usvg::Options::default()).is_err();
    usize::from(png)
        + usize::from(svg)
        + ochre_i18n::active_locale().len()
        + ochre_wire::PROTOCOL as usize
}

#[derive(Default)]
struct State {
    state: ochre_core::State,
}

fn view(state: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    let projects = state.state.projects.len();
    col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(
            text(format!("{projects} projects {}", linked()))
                .font(type_::BODY)
                .color(t.text),
        )
        .child(
            Markdown::new(
                "# Ochre\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\n```math\nx^2\n```",
            )
            .selectable(true)
            .build(&Kit::neutral(cx.system_dark())),
        )
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen(start))]
pub fn start() {
    rune::run(AppSpec::new("Ochre", (390.0, 760.0), State::default, view));
}
