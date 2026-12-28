//! Attachments among the words of a message, after T3's inline context references
//! (`composerAttachmentReferences.ts`, `inline-context-references.ts`). A picture pasted into
//! text leaves a chip at the caret and a tile above the editor; a file is its chip alone. The
//! chip's id is the link the message sends, so it moves, copies and undoes as text does.

use ochre_i18n::t;
use ochre_wire::attachments::{Reference, references};
use rune::{El, TextEdit, Tx, row};
use rune_kit::{Button, ButtonVariant, Dialog, Kit};

use crate::app::AppState;
use crate::attachments::{Pending, split_tail};
use crate::composer::{ComposerState, Pane};

/// Divides a kept draft's words from the attachments its words do not name. Sent messages never
/// hold it: there a last paragraph of links alone means the same.
const TRAY: &str = "\n\n\u{2063}";

/// Where files that are still being saved go: the draft they were pasted into, and its selection
/// then.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Slot {
    draft: Option<String>,
    range: (usize, usize),
    /// The text the range was read in; a selection is replaced only while it still stands.
    text_len: usize,
    /// Pasted with Ctrl+Shift+V: a picture then joins the tiles only.
    tiles_only: bool,
}

/// The picture whose removal the person is asked about.
pub(crate) struct Removal {
    pane: Pane,
    file: String,
    name: String,
}

/// A chip's label: a long name keeps its start and its end (T3's 36 characters, 14 of them last).
pub(crate) fn chip_label(name: &str) -> String {
    const MAX: usize = 36;
    const TAIL: usize = 14;
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= MAX {
        return name.to_owned();
    }
    let head: String = chars[..MAX - TAIL - 1].iter().collect();
    let tail: String = chars[chars.len() - TAIL..].iter().collect();
    format!("{head}…{tail}")
}

/// [`chip_label`], told apart from the chips that already read as `used`: every pasted picture is
/// called image.png. Only the label counts; what is sent names the file.
pub(crate) fn chip_label_among<'a>(
    name: &str,
    used: impl Iterator<Item = &'a str> + Clone,
) -> String {
    let label = chip_label(name);
    let numbered = |n: usize| match n {
        1 => label.clone(),
        n => format!("{label} ({n})"),
    };
    (1..)
        .map(numbered)
        .find(|label| !used.clone().any(|other| other == label))
        .unwrap_or_default()
}

/// The attachment a chip stands for.
pub(crate) fn of_chip(id: &str) -> Option<Reference> {
    let link = references(id).into_iter().next()?;
    (link.range == (0..id.len())).then_some(link)
}

fn pending_of(link: Reference) -> Pending {
    Pending {
        file: link.file,
        name: link.label,
        size: 0,
    }
}

fn add_missing(pending: &mut Vec<Pending>, links: Vec<Reference>) {
    for link in links {
        if !pending.iter().any(|p| p.file == link.file) {
            pending.push(pending_of(link));
        }
    }
}

/// Links after `text`, a word apart, as T3 adds references to a draft that is not shown.
fn appended(text: &str, links: &[String]) -> String {
    let gap = if text.is_empty() || text.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    format!("{text}{gap}{} ", links.join(" "))
}

/// The pending files that go into the words as chips: pictures only where there are words.
fn chips_for(files: &[Pending], blank: bool, tiles_only: bool) -> Vec<&Pending> {
    files
        .iter()
        .filter(|p| {
            // A preview annotation's screenshot belongs to its card.
            let card = p
                .name
                .starts_with(crate::annotation_card::SCREENSHOT_PREFIX);
            !card && (!p.image() || !(blank || tiles_only))
        })
        .collect()
}

/// Puts chips for `files` in place of `range`, a word apart from what is around them. The caret
/// goes after them, or stays with what was typed since.
pub(crate) fn insert_chips(edit: &mut TextEdit, range: (usize, usize), files: &[&Pending]) {
    if files.is_empty() {
        return;
    }
    let clamp = |at: usize| {
        (0..=at.min(edit.text.len()))
            .rev()
            .find(|&at| edit.text.is_char_boundary(at))
            .unwrap_or(0)
    };
    let (start, end) = (clamp(range.0), clamp(range.1));
    let caret = edit.focus;
    let before = edit.text.len();
    edit.undo_group(|edit| {
        edit.set_selection(start, end);
        edit.snap_to_pills();
        let (at, to) = (edit.anchor.min(edit.focus), edit.anchor.max(edit.focus));
        let gap = edit.text[..at]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace());
        let spaced = edit.text[to..].starts_with(' ');
        if gap {
            edit.insert(" ");
        }
        for (i, file) in files.iter().enumerate() {
            let taken: Vec<(String, String)> = edit
                .pills()
                .filter_map(|(range, id)| Some((of_chip(id)?.file, edit.text[range].to_owned())))
                .collect();
            let label = match taken.iter().find(|(name, _)| *name == file.file) {
                Some((_, label)) => label.clone(),
                None => chip_label_among(&file.name, taken.iter().map(|(_, l)| l.as_str())),
            };
            edit.insert_pill(file.link(), &label);
            if i + 1 < files.len() || !spaced {
                edit.insert(" ");
            }
        }
        if spaced {
            edit.set_caret(edit.focus + 1);
        }
    });
    if caret > end {
        edit.set_caret(caret + edit.text.len() - before);
    }
}

impl ComposerState {
    /// Whether a file for this draft is still being saved.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) fn saves_for(&self, draft: &str) -> bool {
        let of = |slot: &Slot| slot.draft.as_deref() == Some(draft);
        self.slots.iter().any(of)
    }

    /// What an attachment is called here: as its chip reads, if the words name it.
    pub(crate) fn name_of(&self, attached: &Pending) -> String {
        let mut chips = self.edit.pills();
        chips
            .find(|(_, id)| of_chip(id).is_some_and(|link| link.file == attached.file))
            .map_or_else(
                || attached.name.clone(),
                |(range, _)| self.edit.text[range].to_owned(),
            )
    }

    fn names(&self, file: &str) -> bool {
        self.edit
            .pills()
            .any(|(_, id)| of_chip(id).is_some_and(|link| link.file == file))
    }

    /// The attachments shown above the editor: a file its words name is its chip alone (T3).
    pub(crate) fn tray(&self) -> Vec<Pending> {
        let shown = |p: &&Pending| p.image() || !self.names(&p.file);
        self.pending.iter().filter(shown).cloned().collect()
    }

    /// Everything the composer holds, as its draft keeps it.
    pub(crate) fn draft_text(&self) -> String {
        let words = crate::commands::serialize(&self.edit);
        if self.pending.is_empty() {
            return words;
        }
        let named = references(&words);
        let tray: Vec<String> = self
            .pending
            .iter()
            .filter(|p| !named.iter().any(|link| link.file == p.file))
            .map(Pending::link)
            .collect();
        format!("{words}{TRAY}{}", tray.join(" "))
    }

    /// Shows a kept draft or a sent message: its words with their chips, the rest as tiles.
    pub(crate) fn fill(&mut self, text: &str) {
        self.pending.clear();
        self.fill_words_of(text, "");
    }

    /// [`Self::fill`] after `ahead`, keeping what is attached.
    pub(crate) fn fill_words_of(&mut self, text: &str, ahead: &str) {
        let (words, tray) = match text.split_once(TRAY) {
            Some((words, tray)) => (words, references(tray)),
            None => split_tail(text),
        };
        let words = if ahead.is_empty() {
            words.to_owned()
        } else {
            crate::composer_memory::restored(ahead, words)
        };
        crate::commands::restore(&mut self.edit, &words);
        add_missing(&mut self.pending, references(&words));
        add_missing(&mut self.pending, tray);
    }

    /// Chips that came in with pasted or undone text attach what they name.
    pub(crate) fn attach_named(&mut self) {
        let named: Vec<Reference> = self
            .edit
            .pills()
            .filter_map(|(_, id)| of_chip(id))
            .collect();
        add_missing(&mut self.pending, named);
    }

    /// Drops an attachment and every chip that names it.
    pub(crate) fn detach(&mut self, file: &str) {
        self.pending.retain(|p| p.file != file);
        let gone: Vec<std::ops::Range<usize>> = self
            .edit
            .pills()
            .filter(|(_, id)| of_chip(id).is_some_and(|link| link.file == file))
            .map(|(range, _)| range)
            .collect();
        self.edit.undo_group(|edit| {
            for range in gone.into_iter().rev() {
                // The space the chip came with goes too.
                let end = range.end + usize::from(edit.text[range.end..].starts_with(' '));
                edit.set_selection(range.start, end);
                edit.insert("");
            }
        });
    }
}

/// The picture a chip stands for, small, in its icon's place.
pub(crate) fn chip_pictures(state: &AppState) -> impl Fn(&str) -> Option<rune::Pixels> + 'static {
    let pictures: std::collections::HashMap<String, rune::Pixels> = state
        .cs()
        .pending
        .iter()
        .filter(|p| p.image())
        .map(|p| {
            let asset = crate::attachments::attachment(&p.file);
            (p.file.clone(), state.thumb(asset, 64))
        })
        .collect();
    move |id| {
        if pictures.is_empty() {
            return None;
        }
        pictures.get(&of_chip(id)?.file).cloned()
    }
}

/// An attachment's chip is quiet, as its tile is.
pub(crate) fn chip_look(kit: &Kit) -> impl Fn(&str) -> rune::PillStyle + 'static {
    let look = rune::PillStyle::new()
        .bg(kit.c.text_base.alpha(0.08))
        .fg(kit.c.text_base)
        .ring(kit.c.border_base, 1.0)
        .radius(5.0);
    move |id| match of_chip(id) {
        Some(_) => look,
        None => rune::PillStyle::new(),
    }
}

/// What a draft's text shows where only its words fit: no links, no tray.
pub(crate) fn words_of(text: &str) -> String {
    let words = text.split_once(TRAY).map_or(text, |(words, _)| words);
    let mut out = String::new();
    let mut at = 0;
    for link in references(text) {
        if link.range.end <= words.len() {
            out.push_str(&words[at..link.range.start]);
            at = link.range.end;
        } else if !out.is_empty() || !words[at..].trim().is_empty() {
            continue;
        }
        out.push_str(&link.label);
        out.push(' ');
    }
    out.push_str(&words[at..]);
    out
}

impl AppState {
    /// Notes where a file being saved for the subject composer will go.
    pub(crate) fn hold_slot(&mut self) {
        let draft = self.draft_key();
        let tiles_only = std::mem::take(&mut self.extra.paste_plain);
        let edit = &self.cs().edit;
        let slot = Slot {
            draft,
            range: (edit.anchor.min(edit.focus), edit.anchor.max(edit.focus)),
            text_len: edit.text.len(),
            tiles_only,
        };
        self.cs_mut().slots.push_back(slot);
    }

    /// Files were saved for the subject composer: they join it in the place kept for them.
    pub(crate) fn place_attachments(&mut self, files: Vec<Pending>, slot: Option<Slot>) {
        let here = self.draft_key();
        if files.is_empty() {
            return;
        }
        if let Some(Slot {
            draft: Some(key),
            tiles_only,
            ..
        }) = &slot
            && here.as_ref() != Some(key)
        {
            return self.place_in_draft(key, files, *tiles_only);
        }
        let composer = self.cs_mut();
        let (range, tiles_only) = match slot {
            Some(slot) => {
                let (start, end) = slot.range;
                let same = slot.text_len == composer.edit.text.len();
                ((start, if same { end } else { start }), slot.tiles_only)
            }
            None => ((composer.edit.focus, composer.edit.focus), false),
        };
        let blank = composer.edit.text.trim().is_empty();
        let chips = chips_for(&files, blank, tiles_only);
        let before = composer.edit.text.len();
        insert_chips(&mut composer.edit, range, &chips);
        // What is still being saved goes after this, wherever that has moved.
        let after = composer.edit.text.len();
        for slot in &mut composer.slots {
            let moved = |at: usize| (at.max(range.1) + after).saturating_sub(before);
            if slot.range.0 >= range.0 {
                slot.range = (moved(slot.range.0), moved(slot.range.1));
            }
            slot.text_len = after;
        }
        composer.pending.extend(files);
        self.composer_changed();
    }

    /// The composer moved to another draft while the files were saved: they join the one they
    /// were meant for.
    fn place_in_draft(&mut self, key: &str, files: Vec<Pending>, tiles_only: bool) {
        let mut kept = ComposerState::default();
        kept.fill(&self.memory.draft(key));
        let mut words = crate::commands::serialize(&kept.edit);
        let links: Vec<String> = chips_for(&files, words.trim().is_empty(), tiles_only)
            .into_iter()
            .map(Pending::link)
            .collect();
        if !links.is_empty() {
            words = appended(&words, &links);
        }
        crate::commands::restore(&mut kept.edit, &words);
        kept.pending.extend(files);
        self.memory.set_draft(key, &kept.draft_text());
    }

    /// The tile's or row's remove button: a picture the words name is asked about first.
    pub(crate) fn remove_attachment(&mut self, file: &str) {
        let composer = self.cs();
        let Some(item) = composer.pending.iter().find(|p| p.file == file) else {
            return;
        };
        if item.image() && composer.names(file) {
            self.extra.removal = Some(Removal {
                pane: self.subject_pane(),
                file: file.to_owned(),
                name: item.name.clone(),
            });
            return;
        }
        self.cs_mut().detach(file);
        self.composer_changed();
    }

    /// A pressed attachment chip or tile: a picture opens large, among the composer's others.
    pub(crate) fn open_pending(&mut self, file: &str, tx: &mut Tx) {
        if ochre_wire::attachments::image_type(file).is_none() {
            return self.open_attachment(file, tx);
        }
        let gallery: Vec<(String, String)> = self
            .cs()
            .pending
            .iter()
            .filter(|p| p.image())
            .map(|p| (p.file.clone(), p.name.clone()))
            .collect();
        if let Some(index) = gallery.iter().position(|(f, _)| f == file) {
            self.open_lightbox(gallery, index, tx);
        }
    }
}

/// T3's question before a picture the words name is removed.
pub(crate) fn dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(removal) = &state.extra.removal else {
        return;
    };
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(t!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.extra.removal = None)
                .build(kit),
        )
        .child(
            Button::new(t!("Remove"))
                .variant(ButtonVariant::Danger)
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                    let Some(removal) = state.extra.removal.take() else {
                        return;
                    };
                    state.as_pane(&removal.pane, |state| {
                        state.cs_mut().detach(&removal.file);
                        state.composer_changed();
                        tx.focus(state.ckey("composer"), false);
                    });
                })
                .build(kit)
                .key("remove-attachment-ok"),
        );
    let said = t!(
        "Remove {name} from the message?\nIt is referenced in your text; removing it also removes every reference.",
        name = removal.name.as_str()
    );
    let (title, detail) = said.split_once('\n').unwrap_or((&said, ""));
    Dialog::new("remove-attachment", title.to_owned())
        .description(detail.to_owned())
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.extra.removal = None)
        .child(actions)
        .build(kit, overlays);
}

#[cfg(test)]
#[path = "inline_attachments_tests.rs"]
mod tests;
