//! T3's Browser tab as it looks: the toolbar (`PreviewChromeRow.tsx`), the empty state
//! (`PreviewEmptyState.tsx`) and the pages that stand in for a page that cannot be shown
//! (`PreviewUnreachable.tsx`).

use crate::broadcast::TextInput;
use ochre_i18n::{jsx, t};
use ochre_wire::preview::{
    Download, HistoryEntry, NavStatus, PreviewTab, PreviewableServer, RECENT_URL_LIMIT,
    history_label, url_host,
};
use rune::{Align, El, ScrollSpec, TextStyle, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::view::{compact_elapsed, glyph, now_millis};

/// The tab's title in the strip: the page's title, else its host, else "Browser" (T3's
/// `surfaceTitle`).
pub(crate) fn tab_title(tab: Option<&PreviewTab>) -> String {
    let Some(tab) = tab else {
        return t!("Browser");
    };
    match &tab.nav {
        NavStatus::Idle => t!("Browser"),
        nav => {
            if !nav.title().trim().is_empty() {
                return nav.title().to_owned();
            }
            nav.url()
                .and_then(url_host)
                .filter(|host| !host.is_empty())
                .unwrap_or_else(|| t!("Browser"))
        }
    }
}

/// The tab's body: toolbar over the page, the empty state, or the stand-in for a failed page.
pub(crate) fn surface(state: &AppState, tab_id: &str, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let Some(tab) = state.browser.tab(tab_id) else {
        return el();
    };
    let problem = state
        .browser
        .problem()
        .map(|p| crate::page_surface::problem_page(&p, &state.browser.install, kit));
    let body = match &tab.nav {
        NavStatus::Idle => empty_state(state, tab_id, kit),
        _ if problem.is_some() => problem.unwrap_or_else(el),
        NavStatus::LoadFailed {
            url,
            download: Some(download),
            ..
        } => file_not_shown(url, download, kit),
        NavStatus::LoadFailed {
            url, description, ..
        } => unreachable_page(state, tab_id, url, description, kit),
        _ => placeholder(state, tab_id, kit),
    };
    col()
        .key("browser-surface")
        .w_full()
        .h_full()
        .child(toolbar(state, tab, kit))
        .children(crate::browser_tools_view::find_bar(state, tab_id, kit))
        .children(crate::browser_auth::auth_card(state, tab_id, kit))
        .children(
            state
                .device_toolbar_shown(tab)
                .then(|| crate::browser_tools_view::device_toolbar(state, tab, kit, overlays)),
        )
        .child(col().w_full().grow(1.0).shrink().min_h(0.0).child(body))
}

/// Where the page sits: the web view is a native window placed over this element.
fn placeholder(state: &AppState, tab_id: &str, kit: &Kit) -> El {
    state.browser.mark_shown(tab_id);
    let id = tab_id.to_owned();
    if state.browser.popped(tab_id) {
        // The page is in a window of its own: say so, and offer the way back.
        let back_id = tab_id.to_owned();
        return col()
            .key(format!("browser-view-{tab_id}"))
            .w_full()
            .grow(1.0)
            .center()
            .gap(12.0)
            .fill(kit.c.bg_base)
            .child(
                Button::new(t!("Close separate preview window"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut AppState| state.browser_popout_close(&back_id))
                    .build(kit)
                    .key("browser-popout-close"),
            );
    }
    let rails = state
        .browser
        .tab(tab_id)
        .map(|tab| crate::browser_tools_view::viewport_rails(state, tab, kit))
        .unwrap_or_default();
    el().key(format!("browser-view-{tab_id}"))
        .w_full()
        .grow(1.0)
        .fill(kit.c.bg_base)
        .on_layout_tx(move |state: &mut AppState, rect, tx: &mut Tx| {
            state.browser_layout(&id, rect, tx.scale());
        })
        .children(state.browser.page_element(tab_id))
        .children(crate::page_surface::dialog_card(state, tab_id, kit))
        .children(rails)
}

fn icon_button(
    key: &str,
    icon: &'static rune::Icon,
    label: String,
    enabled: bool,
    kit: &Kit,
    on: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let button = el()
        .key(key.to_owned())
        .role("button")
        .label(label.clone())
        .help(label)
        .size(tap(24.0), tap(24.0))
        .center()
        .radius(kit.radius.md)
        .child(glyph(
            icon,
            14.0,
            if enabled {
                kit.c.icon_muted
            } else {
                kit.c.icon_faint
            },
        ));
    if enabled {
        button.focusable(true).hover(kit.c.hover).on_press_tx(on)
    } else {
        button.opacity(0.5)
    }
}

/// T3's `PreviewChromeRow`: Back, Forward, Refresh (Stop while loading), the address bar and the
/// loading bar.
fn toolbar(state: &AppState, tab: &PreviewTab, kit: &Kit) -> El {
    let loading = tab.nav.is_loading();
    let idle = matches!(tab.nav, NavStatus::Idle);
    let (back_id, forward_id, reload_id, stop_id) = (
        tab.tab_id.clone(),
        tab.tab_id.clone(),
        tab.tab_id.clone(),
        tab.tab_id.clone(),
    );
    let refresh_label = if loading {
        t!("Stop", context = "stop loading the page")
    } else {
        t!("Refresh")
    };
    let nav = row()
        .role("group")
        .label(t!("Navigation"))
        .gap(2.0)
        .center_y()
        .child(icon_button(
            "browser-back",
            &icons::ARROW_LEFT,
            t!("Back", context = "browser navigation"),
            tab.can_go_back,
            kit,
            move |state, _| state.browser_back(&back_id),
        ))
        .child(icon_button(
            "browser-forward",
            &icons::ARROW_RIGHT,
            t!("Forward", context = "browser navigation"),
            tab.can_go_forward,
            kit,
            move |state, _| state.browser_forward(&forward_id),
        ))
        // T3 spins the refresh arrow while loading; Ochre shows the stop cross instead, as a
        // spinner would repaint continuously.
        .child(icon_button(
            "browser-refresh",
            if loading {
                &icons::CLOSE
            } else {
                &icons::REFRESH
            },
            refresh_label,
            !idle,
            kit,
            move |state, _| {
                if loading {
                    state.browser_stop(&stop_id);
                } else {
                    state.browser_reload(&reload_id);
                }
            },
        ));
    let open_url = tab.nav.url().map(str::to_owned);
    let open_external = icon_button(
        "browser-open-external",
        &icons::EXTERNAL_LINK,
        t!("Open in system browser"),
        open_url.is_some(),
        kit,
        move |state, tx| {
            if let Some(url) = &open_url
                && let Err(error) = state.try_host_url(url, tx)
            {
                state.toast(
                    t!("Unable to open in browser"),
                    Some(error),
                    true,
                    ochre_wire::source_control::Cta::None,
                );
            }
        },
    )
    .group_opacity(crate::layout::at_rest(), 1.0);
    let profile = profile_badge(state, tab, kit);
    let annotate = annotate_button(state, tab, kit);
    let capture = crate::browser_capture::camera_button(state, tab, kit);
    let float_id = tab.tab_id.clone();
    let float = icon_button(
        "browser-float",
        &icons::PANEL_TOP_RIGHT,
        t!("Float preview over chat"),
        !idle,
        kit,
        move |state, _| state.browser_float(&float_id),
    );
    let menu_id = tab.tab_id.clone();
    let more = icon_button(
        "browser-menu",
        &icons::ELLIPSIS,
        t!("Preview menu"),
        true,
        kit,
        move |state, tx| state.browser_menu(&menu_id, tx),
    )
    .help(jsx!("More", context = "more actions menu"));
    let address = TextInput::new(&state.browser.address)
        .label(t!("Search or enter URL"))
        .placeholder(t!("Search or enter URL"))
        .plain()
        .width(None)
        .on_edit(|state: &mut AppState| &mut state.browser.address)
        .on_submit(|state: &mut AppState, tx: &mut Tx| state.browser_submit_address(tx))
        .on_key(|state: &mut AppState, event, _tx| {
            if matches!(event.key, rune::Key::Escape) {
                state.browser_revert_address();
                true
            } else {
                false
            }
        })
        .on_focus_change(|state: &mut AppState, focused, _tx: &mut Tx| {
            state.browser_address_focus(focused);
        })
        .build(kit)
        .key("browser-address-input")
        .grow(1.0);
    let bar = if loading {
        // Stepped, not animated: a third once asked, two thirds once the page has a title.
        let done = if state.browser.stage_of(&tab.tab_id) >= 2 {
            66.0
        } else {
            33.0
        };
        row()
            .key("browser-progress")
            .w_full()
            .h(2.0)
            .child(el().h_full().grow(done).fill(kit.c.bg_accent))
            .child(el().h_full().grow(100.0 - done))
    } else {
        el().key("browser-progress")
            .w_full()
            .h(2.0)
            .fill(kit.c.border_muted.alpha(0.6))
    };
    col()
        .key("browser-toolbar")
        .w_full()
        .h(40.0)
        .child(
            row()
                .w_full()
                .h(38.0)
                .px(8.0)
                .gap(4.0)
                .center_y()
                .hover_group()
                .child(nav)
                .children(profile)
                .child(address)
                .child(open_external)
                .child(annotate)
                .child(capture)
                .child(float)
                .child(more),
        )
        .child(bar)
}

/// T3's `leadingActions`: the tab's profile, named when it is not the one tabs open in.
fn profile_badge(state: &AppState, tab: &PreviewTab, kit: &Kit) -> Option<El> {
    let default = state.settings.browser.default_profile();
    if tab.profile_id == default {
        return None;
    }
    let name = state.tab_profile(tab).name;
    Some(
        rune_kit::Badge::new(name.clone())
            .standard()
            .build(kit)
            .key("browser-profile-badge")
            .help(name)
            .max_w(112.0),
    )
}

/// T3's Annotate button (`PreviewChromeRow.tsx`, `onPickElement`): secondary while a pick runs,
/// its icon in the accent, off while the page has not rendered.
fn annotate_button(state: &AppState, tab: &PreviewTab, kit: &Kit) -> El {
    let active = state.browser.tools.annotating(&tab.tab_id);
    let enabled = state.annotate_available(tab);
    let unreachable = matches!(tab.nav, NavStatus::LoadFailed { .. });
    let label = if active {
        t!("Cancel annotation")
    } else {
        t!("Annotate preview")
    };
    let help = if unreachable {
        t!("Page didn't load. Pick is unavailable until the page renders")
    } else if active {
        t!("Cancel annotation (Esc)")
    } else {
        t!("Annotate elements, regions, and drawings")
    };
    let id = tab.tab_id.clone();
    let button = el()
        .key("browser-annotate")
        .role("button")
        .label(label)
        .help(help)
        .checked(active)
        .size(tap(24.0), tap(24.0))
        .center()
        .radius(kit.radius.md)
        .child(glyph(
            &icons::MOUSE_POINTER_CLICK,
            14.0,
            if active {
                kit.c.icon_accent
            } else if enabled {
                kit.c.icon_muted
            } else {
                kit.c.icon_faint
            },
        ));
    let button = if active {
        button.fill(kit.c.hover)
    } else {
        button
    };
    if enabled || active {
        button
            .focusable(true)
            .hover(kit.c.hover)
            .on_press_tx(move |state: &mut AppState, _: &mut Tx| state.annotate_toggle(&id))
    } else {
        button.opacity(0.5)
    }
}

fn empty_title() -> TextStyle {
    TextStyle::new(17.0, 600.0).lh(24.0)
}

/// The page's own icon, else the globe.
fn page_icon(state: &AppState, url: &str, kit: &Kit, size: f32) -> El {
    state
        .favicon_for(url, size)
        .unwrap_or_else(|| globe_box(kit, size))
}

fn globe_box(kit: &Kit, size: f32) -> El {
    el().size(size, size)
        .center()
        .radius(6.0)
        .border(1.0, kit.c.border_base)
        .fill(kit.c.layer_01)
        .child(glyph(&icons::GLOBE, size * 0.5, kit.c.text_muted))
}

/// T3's `PreviewEmptyState`: "No preview yet", or "Recently used" and "Local servers".
fn empty_state(state: &AppState, tab_id: &str, kit: &Kit) -> El {
    let recents: Vec<&HistoryEntry> = state.browser.recent.iter().take(RECENT_URL_LIMIT).collect();
    let servers = &state.browser.servers;
    if recents.is_empty() && servers.is_empty() {
        return col()
            .key("browser-empty")
            .w_full()
            .grow(1.0)
            .center()
            .gap(12.0)
            .padding(24.0)
            .child(globe_box(kit, 36.0))
            .child(
                text(jsx!("No preview yet"))
                    .font(empty_title())
                    .color(kit.c.text_base),
            )
            .child(
                text(jsx!(
                    "Type a URL above, or run a dev script. Local servers this thread starts will show up here automatically."
                ))
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .align(Align::Center)
                .max_w(360.0)
                .wrap(),
            );
    }
    let mut content = col().w_full().max_w(576.0).gap(24.0);
    if !recents.is_empty() {
        let mut list = list_box(kit);
        for entry in recents {
            list = list.child(recent_row(state, entry, tab_id, kit));
        }
        content = content.child(
            col()
                .w_full()
                .gap(12.0)
                .child(section_title(&icons::HISTORY, jsx!("Recently used"), kit))
                .child(list),
        );
    }
    if !servers.is_empty() {
        let mut list = list_box(kit);
        for server in servers {
            list = list.child(server_row(state, server, tab_id, kit));
        }
        content = content.child(
            col()
                .w_full()
                .gap(12.0)
                .child(section_title(
                    &icons::RADIO_TOWER,
                    jsx!("Local servers"),
                    kit,
                ))
                .child(list)
                .child(
                    text(jsx!(
                        "Select a live local server to open it in this browser tab."
                    ))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .px(4.0)
                    .wrap(),
                ),
        );
    }
    col()
        .key("browser-empty")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .items_center()
        .px(20.0)
        .py(32.0)
        .child(content)
}

fn section_title(icon: &'static rune::Icon, title: String, kit: &Kit) -> El {
    row()
        .gap(8.0)
        .center_y()
        .child(glyph(icon, 16.0, kit.c.text_muted))
        .child(text(title).font(kit.ty.ui_medium).color(kit.c.text_muted))
}

/// T3's `DiscoveryList`: rows in a rounded box with rules between.
fn list_box(kit: &Kit) -> El {
    col()
        .w_full()
        .radius(12.0)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.bg_base)
        .clip_rounded(12.0)
}

fn card_text(title: String, detail: String, kit: &Kit) -> El {
    col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(
            text(title)
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
        .child(
            text(detail)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .truncate(),
        )
}

fn recent_row(state: &AppState, entry: &HistoryEntry, tab_id: &str, kit: &Kit) -> El {
    let label = history_label(&entry.url);
    let visited = compact_elapsed(now_millis() - entry.last_visited_at);
    let (title, detail) = match &entry.title {
        Some(title) => (title.clone(), format!("{label} \u{b7} {visited}")),
        None => (label.clone(), visited),
    };
    let (open_url, remove_url, id) = (entry.url.clone(), entry.url.clone(), tab_id.to_owned());
    row()
        .key(format!("browser-recent-{}", entry.url))
        .w_full()
        .hover_group()
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(
            row()
                .key(format!("browser-recent-open-{}", entry.url))
                .role("button")
                .label(title.clone())
                .help(entry.url.clone())
                .focusable(true)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .px(12.0)
                .py(12.0)
                .pr(40.0)
                .gap(12.0)
                .center_y()
                .hover(kit.c.text_base.alpha(0.06))
                .on_press(move |state: &mut AppState| state.browser_load(&id, &open_url))
                .child(page_icon(state, &entry.url, kit, 28.0))
                .child(card_text(title, detail, kit)),
        )
        .child(
            el().key(format!("browser-recent-remove-{}", entry.url))
                .role("button")
                .label(t!("Remove {url} from history", url = label.as_str()))
                .help(t!("Remove {url} from history", url = label.as_str()))
                .focusable(true)
                .absolute(f32::NAN, f32::NAN)
                .size(tap(24.0), tap(24.0))
                .center()
                .radius(kit.radius.sm)
                .hover(kit.c.hover)
                .group_opacity(crate::layout::at_rest(), 1.0)
                .on_press(move |state: &mut AppState| state.browser_remove_recent(&remove_url))
                .child(glyph(&icons::CLOSE, 14.0, kit.c.icon_muted)),
        )
}

fn server_row(state: &AppState, entry: &PreviewableServer, tab_id: &str, kit: &Kit) -> El {
    let server = &entry.server;
    let title = server
        .process_name
        .clone()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            t!(
                "Listening",
                context = "a local server is listening on a port"
            )
        });
    let (url, id) = (entry.requested_url.clone(), tab_id.to_owned());
    row()
        .key(format!("browser-server-{}:{}", server.host, server.port))
        .role("button")
        .label(title.clone())
        .focusable(true)
        .w_full()
        .px(12.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .hover(kit.c.text_base.alpha(0.06))
        .on_press(move |state: &mut AppState| {
            if let Ok(url) = ochre_wire::preview::normalize_preview_url(&url) {
                state.browser_load(&id, &url);
            }
        })
        .child(page_icon(state, &entry.requested_url, kit, 28.0))
        .child(card_text(
            title,
            format!("{}:{}", server.host, server.port),
            kit,
        ))
}

/// T3's `PreviewUnreachable` message for an error name.
fn describe_error(description: &str) -> String {
    match description {
        "ERR_NAME_NOT_RESOLVED" | "ERR_NAME_RESOLUTION_FAILED" => {
            t!("DNS address could not be found")
        }
        "ERR_CONNECTION_REFUSED" => t!("Connection refused"),
        "ERR_SOCKS_CONNECTION_FAILED" => t!("Could not reach this port on the environment"),
        "ERR_CONNECTION_RESET" => t!("Connection was reset"),
        "ERR_CONNECTION_CLOSED" => t!("Connection was closed"),
        "ERR_CONNECTION_TIMED_OUT" | "ERR_TIMED_OUT" => t!("Connection timed out"),
        "ERR_INTERNET_DISCONNECTED" => t!("No internet connection"),
        "ERR_CERT_AUTHORITY_INVALID" => t!("Certificate authority is not trusted"),
        "ERR_CERT_COMMON_NAME_INVALID" => t!("Certificate hostname mismatch"),
        "ERR_CERT_DATE_INVALID" => t!("Certificate is expired or not yet valid"),
        "ERR_TOO_MANY_REDIRECTS" => t!("Too many redirects"),
        "" => t!("Network error"),
        other => other.to_owned(),
    }
}

/// The page's picture: a document struck through.
static ERROR_ICON: rune::Icon = rune::Icon {
    name: "ochre-preview-error",
    view: 64.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round"><path d="M16 12 L48 12 L48 52 L16 52 Z"/><path d="M22 22 L42 22 M22 30 L36 30 M22 38 L40 38"/><path d="M52 8 L12 56"/></g>"#,
};

fn notice_page(kit: &Kit, children: Vec<El>, footer: El) -> El {
    let mut inner = col()
        .w_full()
        .max_w(576.0)
        .h_full()
        .px(32.0)
        .py(48.0)
        .child(glyph(&ERROR_ICON, 48.0, kit.c.text_muted).mb(24.0));
    for child in children {
        inner = inner.child(child);
    }
    col()
        .key("browser-notice")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .fill(kit.c.bg_base)
        .scroll(ScrollSpec::default())
        .items_center()
        .child(inner.child(el().grow(1.0).min_h(32.0)).child(footer))
}

fn heading(title: String, kit: &Kit) -> El {
    text(title)
        .font(TextStyle::new(24.0, 600.0).lh(32.0))
        .color(kit.c.text_base)
        .mb(12.0)
        .wrap()
}

/// T3's `PreviewUnreachable`: "This site can't be reached".
fn unreachable_page(state: &AppState, tab_id: &str, url: &str, description: &str, kit: &Kit) -> El {
    let host = url_host(url).unwrap_or_else(|| url.to_owned());
    let label = if description.is_empty() {
        "ERR_FAILED".to_owned()
    } else {
        description.to_owned()
    };
    let mut children = vec![
        heading(jsx!("This site can\u{2019}t be reached"), kit),
        row()
            .wrap()
            .child(text(host).font(kit.ty.ui_medium).color(kit.c.text_base))
            .child(
                text(format!(": {}.", describe_error(description)))
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted),
            ),
    ];
    if state.browser.details {
        children.push(
            col()
                .w_full()
                .mt(24.0)
                .padding(16.0)
                .gap(8.0)
                .radius(8.0)
                .border(1.0, kit.c.border_muted)
                .fill(kit.c.layer_01)
                .child(
                    text(jsx!("Try:"))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
                .children(
                    [
                        jsx!("Checking your connection"),
                        jsx!("Confirming the dev server is running"),
                        jsx!("Checking the proxy and the firewall"),
                    ]
                    .into_iter()
                    .map(|line| {
                        text(format!("\u{2022} {line}"))
                            .font(kit.ty.ui)
                            .color(kit.c.text_muted)
                            .wrap()
                    }),
                ),
        );
    }
    children.push(
        text(label)
            .font(kit.ty.small)
            .color(kit.c.text_faint)
            .mt(32.0),
    );
    let id = tab_id.to_owned();
    let footer = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new(if state.browser.details {
                t!("Hide details")
            } else {
                t!("Details")
            })
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline)
            .on_press(|state: &mut AppState| state.browser.details = !state.browser.details)
            .build(kit)
            .key("browser-details"),
        )
        .child(el().grow(1.0))
        .child(
            Button::new(jsx!("Reload"))
                .control_size(ControlSize::Small)
                .on_press(move |state: &mut AppState| state.browser_reload(&id))
                .build(kit)
                .key("browser-reload"),
        );
    notice_page(kit, children, footer)
}

/// T3's `PreviewFileNotShown`: a download instead of a page.
fn file_not_shown(url: &str, download: &Download, kit: &Kit) -> El {
    let file_name = download.file_name.as_str();
    let host = url_host(url).unwrap_or_else(|| url.to_owned());
    let children = vec![
        heading(jsx!("This file can\u{2019}t be shown here"), kit),
        text(t!(
            "{fileName} from {host} was downloaded instead.",
            fileName = file_name,
            host = host.as_str()
        ))
        .font(kit.ty.ui)
        .color(kit.c.text_muted)
        .wrap(),
    ];
    let open_url = url.to_owned();
    // Where the browser saved it, as a folder to show; else the address, for the system browser.
    let saved_in = download
        .saved_to
        .as_deref()
        .and_then(|path| std::path::Path::new(path).parent())
        .map(crate::chat_links::file_url);
    let download_url = url.to_owned();
    let footer = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(el().grow(1.0))
        .child(
            Button::new(jsx!("Open in browser"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.open_host_url(&open_url, tx);
                })
                .build(kit)
                .key("browser-open-file"),
        )
        .child(
            Button::new(t!("Download", context = "verb"))
                .control_size(ControlSize::Small)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.open_host_url(saved_in.as_deref().unwrap_or(&download_url), tx);
                })
                .build(kit)
                .key("browser-download"),
        );
    notice_page(kit, children, footer)
}
