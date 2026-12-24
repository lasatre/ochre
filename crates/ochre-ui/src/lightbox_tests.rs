use super::*;
use ochre_core::{ItemKind, TurnStatus};

const BAND: f32 = 40.0;
const BUTTONS: f32 = 138.0;
const WINDOWS: [(f32, f32); 3] = [(1600.0, 1000.0), (900.0, 500.0), (390.0, 800.0)];

/// A thread with one message that carries pictures of these sizes, after `words`.
fn chat(
    words: &str,
    pictures: &[(u32, u32)],
    window: (f32, f32),
) -> (rune::Runtime<AppState>, Vec<String>) {
    let state = crate::palette::tests::state_with_threads();
    let dir = state.platform.attachments_dir();
    std::fs::create_dir_all(&dir).expect("attachments");
    let files: Vec<String> = pictures
        .iter()
        .enumerate()
        .map(|(i, (w, h))| {
            let file = format!("p{i}.png");
            image::RgbImage::from_pixel(*w, *h, image::Rgb([200, 40, 40]))
                .save(dir.join(&file))
                .expect("picture");
            file
        })
        .collect();
    let links: Vec<String> = files
        .iter()
        .map(|f| format!("![image.png](attachment:{f})"))
        .collect();
    let text = if words.is_empty() {
        links.join(" ")
    } else {
        format!("{words}\n\n{}", links.join(" "))
    };
    let mut view = crate::view::tests::view_of(
        vec![crate::view::tests::item(
            "m1",
            1,
            ItemKind::UserMessage { text },
        )],
        TurnStatus::Completed,
    );
    view.summary.thread.id = ochre_core::ThreadId::from("t1");
    let mut ui = rune::Runtime::new(state, crate::view::view, window, rune::Env::new(true, 1.0));
    let mut insets = rune::ChromeInsets::default();
    insets.height = BAND;
    insets.trailing = BUTTONS;
    ui.set_chrome_insets(insets);
    // A narrow window goes to its home screen first.
    settle(&mut ui);
    ui.update(|state, tx| {
        state.phone_tick(tx);
        state.selected = Some(ochre_core::ThreadId::from("t1"));
        state.thread = Some(view);
    });
    settle(&mut ui);
    (ui, files)
}

fn settle(ui: &mut rune::Runtime<AppState>) {
    for i in 0..20 {
        ui.frame(f64::from(i) / 20.0);
    }
}

fn rect(ui: &rune::Runtime<AppState>, key: &str) -> [f32; 4] {
    ui.presented(key).unwrap_or_else(|| panic!("no {key}")).0
}

fn click(ui: &mut rune::Runtime<AppState>, x: f32, y: f32) {
    ui.pointer_move(x, y);
    ui.pointer_down(x, y);
    ui.pointer_up(x, y);
    settle(ui);
}

fn press(key: Key) -> KeyEvent {
    KeyEvent {
        key,
        mods: rune::Mods::default(),
    }
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.0
}

#[test]
fn a_sent_pictures_slot_has_the_pictures_shape() {
    // Wide and low, tall, tiny, huge, square, a sliver.
    for (w, h) in [
        (683, 88),
        (300, 1500),
        (12, 9),
        (4000, 3000),
        (512, 512),
        (3000, 20),
    ] {
        for window in WINDOWS {
            let (ui, files) = chat("look at this", &[(w, h)], window);
            let slot = rect(&ui, &format!("media-{}", files[0]));
            let bubble = rect(&ui, "bubble-m1");
            let (w, h) = (w as f32, h as f32);
            let said = format!("{w}x{h} at {window:?}: {slot:?} over {bubble:?}");
            assert!(slot[3] <= 192.5 && slot[3] <= h.max(24.0) + 0.5, "{said}");
            assert!(slot[2] <= w.max(24.0) + 0.5, "{said}");
            let shaped = near(slot[2] * h / w, slot[3]) || slot[2] <= 24.5 || slot[3] <= 24.5;
            assert!(shaped, "{said}");
            // Right under it comes the bubble, and both end at the same edge.
            assert!(near(bubble[1] - (slot[1] + slot[3]), 4.0), "{said}");
            assert!(near(slot[0] + slot[2], bubble[0] + bubble[2]), "{said}");
        }
    }
}

/// The window, or only the pane beside a chat once one is open.
fn chat_or_pane(state: &AppState, cx: &mut rune::Cx<AppState>) -> El {
    let Some(id) = state.side_chats.panes.keys().next() else {
        return crate::view::view(state, cx);
    };
    let look = crate::theme::look(&state.settings.appearance, true);
    rune::col()
        .w_full()
        .h_full()
        .child(crate::side_chat_ui::pane(state, id, &look.kit))
}

/// Nothing that follows a picture lies on it, in any frame from the first one on: right after
/// sending and after a restart alike the picture is not decoded yet then.
#[test]
fn what_follows_a_picture_never_lies_on_it() {
    use crate::view::tests::{item, view_of};
    let id = ochre_core::ThreadId::from("t1");
    // The whole window, or the pane beside a chat alone, down to a small width.
    for (width, in_panel) in [
        (1600.0, false),
        (390.0, false),
        (420.0, true),
        (260.0, true),
    ] {
        // The last one's size cannot be told from its file.
        for (w, h) in [(263, 1030), (683, 88), (0, 0)] {
            let state = crate::palette::tests::state_with_threads();
            let dir = state.platform.attachments_dir();
            std::fs::create_dir_all(&dir).expect("attachments");
            if w == 0 {
                std::fs::write(dir.join("p.png"), b"no picture").expect("file");
            } else {
                image::RgbImage::from_pixel(w, h, image::Rgb([200, 40, 40]))
                    .save(dir.join("p.png"))
                    .expect("picture");
            }
            let mut view = view_of(
                vec![
                    item(
                        "m1",
                        1,
                        ItemKind::UserMessage {
                            text: "what is this?\n\n![image.png](attachment:p.png)".into(),
                        },
                    ),
                    item(
                        "m2",
                        2,
                        ItemKind::ToolCall {
                            call_id: "c1".into(),
                            name: "Bash".into(),
                            input: serde_json::json!({"command": "ls"}),
                            output: Some("a".into()),
                            is_error: false,
                        },
                    ),
                    item(
                        "m3",
                        3,
                        ItemKind::AssistantText {
                            text: "An answer.".into(),
                        },
                    ),
                ],
                TurnStatus::Completed,
            );
            view.summary.thread.id = id.clone();
            let mut ui = rune::Runtime::new(
                state,
                chat_or_pane,
                (width, 800.0),
                rune::Env::new(true, 1.0),
            );
            settle(&mut ui);
            ui.update(|state, tx| {
                state.phone_tick(tx);
                if in_panel {
                    state.side_chats.panes.insert(
                        id.clone(),
                        crate::side_chat_ui::Pane {
                            view: Some(view),
                            _watch: None,
                        },
                    );
                } else {
                    state.selected = Some(id.clone());
                    state.thread = Some(view);
                }
            });
            for frame in 0..20 {
                ui.frame(f64::from(frame) / 20.0);
                let slot = rect(&ui, "media-p.png");
                let bubble = rect(&ui, "bubble-m1");
                let fold = rect(&ui, "fold-turn-1");
                let said = format!(
                    "{w}x{h} at {width}, panel {in_panel}, frame {frame}: {slot:?} {bubble:?} {fold:?}"
                );
                assert!(near(bubble[1] - (slot[1] + slot[3]), 4.0), "{said}");
                assert!(fold[1] >= bubble[1] + bubble[3], "{said}");
                assert!(slot[3] <= 192.5, "{said}");
                // The picture fills a slot of its own shape; a very low one is 24 points at least.
                if w > 0 {
                    assert!(
                        (slot[2] * h as f32 / w as f32 - slot[3]).abs() < 2.5,
                        "{said}"
                    );
                }
            }
        }
    }
}

#[test]
fn several_pictures_share_one_shape() {
    for n in 2..6 {
        for window in WINDOWS {
            let (ui, files) = chat("", &vec![(683, 88); n], window);
            let whole = rect(&ui, "media-collage");
            assert!(whole[2] <= 320.5 && whole[2] > 200.0, "{n}: {whole:?}");
            let height = if n < 4 {
                192.0
            } else {
                n.div_ceil(2) as f32 * 97.0 - 1.0
            };
            assert!(near(whole[3], height), "{n}: {whole:?}");
            for file in &files {
                let cell = rect(&ui, &format!("media-{file}"));
                assert!(cell[2] > 40.0 && cell[3] > 90.0, "{n}: {cell:?}");
                assert!(cell[0] + cell[2] <= whole[0] + whole[2] + 0.5);
            }
            // No words, no bubble.
            assert!(ui.presented("bubble-m1").is_none());
        }
    }
}

#[test]
fn an_attached_pictures_name_is_not_repeated_below_the_words() {
    let shown = |source: &str| crate::view::inline_refs(source).0;
    assert_eq!(shown("look\n\n![image.png](attachment:a.png)"), "look");
    assert_eq!(
        shown("look\n\n![a](attachment:a.png) [b.txt](attachment:b.txt)"),
        "look"
    );
    assert_eq!(shown("![a](attachment:a.png)"), "");
    // Among the words it stays where it was put.
    assert_eq!(shown("see ![a](attachment:a.png)"), "see a");
    assert_eq!(shown("![a](attachment:a.png) is odd"), "a is odd");
    assert_eq!(
        shown("see ![a](attachment:a.png)\n\n![b](attachment:b.png)"),
        "see a"
    );
}

#[test]
fn a_picture_opens_at_its_own_size_at_most_and_whole() {
    for (w, h) in [
        (683, 88),
        (300, 3000),
        (12, 9),
        (4000, 3000),
        (512, 512),
        (3000, 20),
    ] {
        for window in WINDOWS {
            let (mut ui, files) = chat("", &[(w, h)], window);
            let slot = rect(&ui, &format!("media-{}", files[0]));
            click(&mut ui, slot[0] + slot[2] / 2.0, slot[1] + slot[3] / 2.0);
            let shown = rect(&ui, "lightbox-image");
            let (w, h) = (w as f32, h as f32);
            let said = format!("{w}x{h} at {window:?}: {shown:?}");
            assert!(shown[2] <= w + 0.5 && shown[3] <= h + 0.5, "{said}");
            assert!(shown[0] >= 0.0 && shown[0] + shown[2] <= window.0, "{said}");
            assert!(
                shown[1] >= BAND && shown[1] + shown[3] <= window.1,
                "{said}"
            );
            assert!(near(shown[0] + shown[2] / 2.0, window.0 / 2.0), "{said}");
            let shaped = near(shown[2] * h / w, shown[3]) || shown[3] <= 1.5;
            assert!(shaped, "{said}");
            let close = rect(&ui, "lightbox-close");
            assert!(close[1] >= BAND, "{said}: close {close:?}");
            assert!(
                close[1] + close[3] <= shown[1] + 0.5,
                "{said}: close {close:?}"
            );
        }
    }
}

#[test]
fn a_press_beside_the_picture_escape_and_the_button_close_it() {
    let (mut ui, files) = chat("", &[(683, 88)], WINDOWS[0]);
    let slot = rect(&ui, &format!("media-{}", files[0]));
    let open = |ui: &mut rune::Runtime<AppState>| {
        click(ui, slot[0] + 20.0, slot[1] + 20.0);
        assert!(ui.state.lightbox.is_some());
    };
    open(&mut ui);
    click(&mut ui, 60.0, 500.0);
    assert!(ui.state.lightbox.is_none());
    open(&mut ui);
    ui.key(press(Key::Escape));
    settle(&mut ui);
    assert!(ui.state.lightbox.is_none());
    open(&mut ui);
    let name = rect(&ui, "lightbox-name");
    click(&mut ui, name[0] + 5.0, name[1] + 5.0);
    assert!(ui.state.lightbox.is_some(), "its name does not close it");
    let close = rect(&ui, "lightbox-close");
    click(&mut ui, close[0] + 16.0, close[1] + 16.0);
    assert!(ui.state.lightbox.is_none());
}

#[test]
fn a_click_zooms_about_the_pointer_and_keys_page_and_pan() {
    let (mut ui, files) = chat("", &[(1200, 800), (683, 88)], WINDOWS[0]);
    let slot = rect(&ui, &format!("media-{}", files[0]));
    click(&mut ui, slot[0] + 20.0, slot[1] + 20.0);
    let fitted = rect(&ui, "lightbox-image");
    click(&mut ui, fitted[0] + 10.0, fitted[1] + 10.0);
    assert_eq!(ui.state.lightbox_zoom().0, 2.0);
    let zoomed = rect(&ui, "lightbox-image");
    assert!(zoomed[2] > fitted[2] && zoomed[2] <= WINDOWS[0].0 && zoomed[3] <= WINDOWS[0].1);
    assert_eq!(ui.state.lightbox_zoom().1, [0.0, 10.0], "the corner stays");
    // Zoomed, the arrows pan; fitted, they page.
    ui.key(press(Key::Right));
    settle(&mut ui);
    assert_eq!(ui.state.lightbox_zoom().1, [KEY_PAN, 10.0]);
    ui.key(press(Key::Text("0".into())));
    settle(&mut ui);
    assert_eq!(ui.state.lightbox_zoom(), (1.0, [0.0, 0.0]));
    ui.key(press(Key::Right));
    settle(&mut ui);
    assert_eq!(ui.state.lightbox.as_ref().map(|s| s.index), Some(1));
    let second = rect(&ui, "lightbox-image");
    assert!(
        near(second[2], 683.0) && near(second[3], 88.0),
        "{second:?}"
    );
    let next = rect(&ui, "lightbox-next");
    click(&mut ui, next[0] + 10.0, next[1] + 10.0);
    assert_eq!(ui.state.lightbox.as_ref().map(|s| s.index), Some(0));
}

#[test]
fn a_picture_of_a_reply_opens_at_its_own_size_or_says_it_is_gone() {
    let (mut ui, _) = chat("look", &[(30, 30)], (1600.0, 1000.0));
    let dir = ui.state.platform.attachments_dir();
    let path = dir.join("beside.png");
    image::RgbImage::from_pixel(300, 120, image::Rgb([200, 40, 40]))
        .save(&path)
        .expect("picture");
    let open = |ui: &mut rune::Runtime<AppState>, path: &std::path::Path| {
        let path = path.to_string_lossy().replace('\\', "/");
        ui.update(|state, tx| {
            let media = state.linked_media(&path).expect("a picture");
            state.open_media(media, tx);
        });
    };
    open(&mut ui, &path);
    let known = |ui: &rune::Runtime<AppState>| {
        let state = &ui.state;
        let shown = state.lightbox.as_ref().expect("open");
        state.picture_size(&shown.gallery[0].0)
    };
    for _ in 0..200 {
        settle(&mut ui);
        if known(&ui).is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        ui.update(|_, _| {});
    }
    ui.update(|_, _| {});
    settle(&mut ui);
    let [_, _, w, h] = rect(&ui, "lightbox-image");
    assert_eq!((w, h), (300.0, 120.0));
    ui.update(|state, tx| state.close_lightbox(tx));

    open(&mut ui, &dir.join("gone.png"));
    for _ in 0..200 {
        settle(&mut ui);
        if ui.presented("lightbox-missing").is_some() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        ui.update(|_, _| {});
    }
    panic!("a missing picture is not named");
}
