use super::*;

fn file(name: &str, file: &str) -> Pending {
    Pending {
        file: file.into(),
        name: name.into(),
        size: 10,
    }
}

fn state() -> AppState {
    let mut state = crate::palette::tests::state_with_threads();
    state.selected = Some("t1".into());
    state
}

fn write(state: &mut AppState, text: &str, caret: usize) {
    state.cs_mut().edit.replace_text(text);
    state.cs_mut().edit.set_caret(caret);
}

/// What pasting does: the place is kept, and the saved file arrives later.
fn paste(state: &mut AppState, files: Vec<Pending>) {
    state.hold_slot();
    state.attached(None, Ok(files));
}

fn sent(state: &AppState) -> String {
    let typed = crate::commands::serialize(&state.cs().edit);
    crate::attachments::message_with(&typed, &state.cs().pending)
}

#[test]
fn a_picture_pasted_into_text_goes_in_at_the_caret_and_keeps_its_tile() {
    let mut state = state();
    write(&mut state, "compare this with that", 12);
    paste(&mut state, vec![file("one.png", "a.png")]);
    assert_eq!(state.cs().edit.text, "compare this one.png with that");
    assert_eq!(state.cs().tray().len(), 1);
    // The next one, at the caret the first left, and one at the end of the text.
    paste(&mut state, vec![file("two.png", "b.png")]);
    let end = state.cs().edit.text.len();
    state.cs_mut().edit.set_caret(end);
    paste(&mut state, vec![file("three.png", "c.png")]);
    assert_eq!(
        sent(&state),
        "compare this ![one.png](attachment:a.png) ![two.png](attachment:b.png) with that \
         ![three.png](attachment:c.png) "
    );
}

#[test]
fn a_picture_alone_is_a_tile_and_a_file_is_always_a_chip() {
    let mut state = state();
    paste(&mut state, vec![file("one.png", "a.png")]);
    assert_eq!(state.cs().edit.text, "");
    assert_eq!(sent(&state), "![one.png](attachment:a.png)");
    paste(&mut state, vec![file("notes.txt", "b.txt")]);
    assert_eq!(state.cs().edit.text, "notes.txt ");
    // The file's chip stands for it: no row repeats it above the editor.
    assert_eq!(state.cs().tray(), vec![file("one.png", "a.png")]);
    // Ctrl+Shift+V keeps a picture out of the words.
    state.extra.paste_plain = true;
    paste(&mut state, vec![file("two.png", "c.png")]);
    assert_eq!(state.cs().edit.text, "notes.txt ");
    assert_eq!(state.cs().tray().len(), 2);
}

#[test]
fn what_is_typed_while_a_picture_is_saved_stays_after_it() {
    let mut state = state();
    write(&mut state, "see", 3);
    state.hold_slot();
    state.hold_slot();
    state.cs_mut().edit.insert(" and go on");
    state.attached(None, Ok(vec![file("one.png", "a.png")]));
    state.attached(None, Ok(vec![file("two.png", "b.png")]));
    assert_eq!(state.cs().edit.text, "see one.png two.png and go on");
    let edit = &state.cs().edit;
    assert_eq!(edit.focus, edit.text.len());
}

#[test]
fn a_paste_replaces_the_selection() {
    let mut state = state();
    write(&mut state, "look HERE now", 0);
    state.cs_mut().edit.set_selection(5, 9);
    state.hold_slot();
    state.hold_slot();
    state.attached(None, Ok(vec![file("one.png", "a.png")]));
    state.attached(None, Ok(vec![file("two.png", "b.png")]));
    assert_eq!(state.cs().edit.text, "look one.png two.png now");
}

#[test]
fn a_picture_saved_after_the_thread_changed_joins_the_draft_it_was_pasted_into() {
    let mut state = state();
    write(&mut state, "first", 5);
    state.composer_changed();
    state.hold_slot();
    // The other thread's composer has the slot's queue too: it is the same editor.
    state.selected = Some("t2".into());
    state.cs_mut().fill("");
    state.attached(None, Ok(vec![file("one.png", "a.png")]));
    assert_eq!(state.cs().pending, vec![]);
    let kept = state.memory.draft("t1");
    state.selected = Some("t1".into());
    state.cs_mut().fill(&kept);
    assert_eq!(state.cs().edit.text, "first one.png ");
    assert_eq!(state.cs().pending.len(), 1);
}

#[test]
fn deleting_undoing_and_pasting_text_keep_chip_and_file_together() {
    let mut state = state();
    write(&mut state, "see", 3);
    paste(&mut state, vec![file("one.png", "a.png")]);
    let whole = crate::commands::serialize(&state.cs().edit);
    // The chip goes, the picture stays attached.
    state.cs_mut().edit.set_selection(3, 12);
    state.cs_mut().edit.insert("");
    state.composer_changed();
    assert_eq!(state.cs().edit.text, "see");
    assert_eq!(state.cs().pending.len(), 1);
    state.cs_mut().edit.undo();
    state.composer_changed();
    assert_eq!(crate::commands::serialize(&state.cs().edit), whole);
    // A chip that arrives with pasted text brings its file.
    state.selected = Some("t2".into());
    state.cs_mut().fill("");
    let chip = file("one.png", "a.png").link();
    state.cs_mut().edit.insert_pill(chip, "one.png");
    state.composer_changed();
    assert_eq!(state.cs().pending[0].file, "a.png");
}

#[test]
fn removing_a_tile_the_words_name_asks_and_then_takes_the_chips_too() {
    let mut state = state();
    write(&mut state, "a b", 1);
    paste(&mut state, vec![file("one.png", "a.png")]);
    state.remove_attachment("a.png");
    assert!(state.extra.removal.is_some());
    assert_eq!(state.cs().pending.len(), 1);
    state.cs_mut().detach("a.png");
    assert_eq!(state.cs().edit.text, "a b");
    assert!(state.cs().pending.is_empty());
    // One no word names goes at once.
    state.extra.removal = None;
    state.cs_mut().pending.push(file("two.png", "b.png"));
    state.remove_attachment("b.png");
    assert!(state.extra.removal.is_none() && state.cs().pending.is_empty());
}

#[test]
fn a_draft_keeps_chips_and_tiles_each_in_its_place() {
    let mut state = state();
    write(&mut state, "look\n\n", 6);
    paste(&mut state, vec![file("one.png", "a.png")]);
    state.cs_mut().pending.push(file("two.png", "b.png"));
    let (text, wire) = (state.cs().edit.text.clone(), sent(&state));
    let kept = state.cs().draft_text();
    let mut again = ComposerState::default();
    again.fill(&kept);
    assert_eq!(again.edit.text, text);
    assert_eq!(again.pending.len(), 2);
    assert_eq!(again.draft_text(), kept);
    // A tile alone is a draft too, and shows its name where drafts are listed.
    let mut tile = ComposerState::default();
    tile.pending.push(file("two.png", "b.png"));
    assert_eq!(words_of(&tile.draft_text()).trim(), "two.png");
    assert_eq!(words_of(&kept).trim(), "look\n\none.png");
    // A sent message fills the composer again: its closing links are tiles.
    again.fill("look\n\n![two.png](attachment:b.png)");
    assert_eq!(again.edit.text, "look");
    assert_eq!(again.pending.len(), 1);
    assert!(!wire.contains('\u{2063}'));
}

#[test]
fn a_draft_with_pictures_is_there_after_a_switch_and_back() {
    let mut state = state();
    write(&mut state, "see", 3);
    paste(&mut state, vec![file("one.png", "a.png")]);
    let shown = state.cs().edit.text.clone();
    let mut ui = rune::Runtime::new(
        state,
        crate::view::view,
        (1280.0, 800.0),
        rune::Env::new(true, 1.0),
    );
    ui.update(|state, tx| state.select_thread("t2".into(), tx));
    assert!(ui.state.cs().pending.is_empty() && ui.state.cs().edit.text.is_empty());
    ui.update(|state, tx| state.select_thread("t1".into(), tx));
    assert_eq!(ui.state.cs().edit.text, shown);
    assert_eq!(ui.state.cs().pending.len(), 1);
}

#[test]
fn a_long_name_keeps_its_start_and_its_end() {
    assert_eq!(chip_label("image.png"), "image.png");
    let label = chip_label("a-very-long-name-of-a-screenshot-taken-today.png");
    assert_eq!(label.chars().count(), 36);
    assert!(label.starts_with("a-very-long") && label.ends_with("ken-today.png"));
}

#[test]
fn pictures_of_one_name_are_told_apart_and_sent_as_they_are() {
    let mut state = state();
    write(&mut state, "compare with", 7);
    paste(&mut state, vec![file("image.png", "one.png")]);
    let at = state.cs().edit.text.len();
    state.cs_mut().edit.set_caret(at);
    paste(&mut state, vec![file("image.png", "two.png")]);
    assert_eq!(
        state.cs().edit.text,
        "compare image.png with image.png (2) "
    );
    let words = crate::commands::serialize(&state.cs().edit);
    assert_eq!(words.matches("[image.png](").count(), 2, "{words}");
    assert!(!words.contains("(2)"), "{words}");
    let names: Vec<String> = state
        .cs()
        .pending
        .iter()
        .map(|p| state.cs().name_of(p))
        .collect();
    assert_eq!(names, ["image.png", "image.png (2)"]);
    // The sent bubble and a draft that comes back read the same.
    let (shown, _) = crate::view::inline_refs(&words);
    assert_eq!(shown.trim(), "compare image.png with image.png (2)");
    let draft = state.cs().draft_text();
    let mut again = ComposerState::default();
    again.fill(&draft);
    assert_eq!(again.edit.text, state.cs().edit.text);
    assert_eq!(again.pending.len(), 2);
}
