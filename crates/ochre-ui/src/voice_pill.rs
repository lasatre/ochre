//! The dictation widgets (T3's `ComposerSpeechButton.tsx`, `VoiceInputPill.tsx`,
//! `VoiceInputErrorPill.tsx`): the microphone button, the capsule with the elapsed time and the
//! 24-bar waveform while recording, its transcribing and cleaning-up states, the error capsule,
//! and the live preview text. Bars move only when the microphone reports a level, so nothing
//! animates on its own.

use ochre_i18n::t;
use ochre_voice::dictation::{ErrorAction, ErrorCode, Phase, State};
use rune::{Color, El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;
use crate::voice_ui::{BARS, Target, error_label, localized};

/// T3's `WAVEFORM_REST_SCALE`.
const REST: f32 = 0.2;
const BAR_HEIGHT: f32 = 16.0;

fn target_key(target: &Target) -> String {
    match target {
        Target::Composer(None) => "main".into(),
        Target::Composer(Some(id)) => format!("side-{id}"),
        Target::Cite => "cite".into(),
        Target::Review => "review".into(),
        Target::PrComment(k) => format!("pr-comment-{k}"),
        Target::PrReview(k) => format!("pr-review-{k}"),
        Target::PrLine(k) => format!("pr-line-{k}"),
        Target::IssueComment(k) => format!("issue-comment-{k}"),
        Target::ModelTest => "model-test".into(),
    }
}

/// The waveform: one bar per recent level, newest on the right.
pub(crate) fn waveform(levels: &[f32; BARS], kit: &Kit) -> El {
    let mut bars = row()
        .h(BAR_HEIGHT)
        .gap(2.0)
        .center_y()
        .justify_end()
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    for level in levels {
        bars = bars.child(
            el().w(2.0)
                .h(BAR_HEIGHT * level.max(REST))
                .radius(1.0)
                .fill(
                    kit.c
                        .text_base
                        .alpha((0.3 + level * 0.55) * kit.c.text_base.a),
                ),
        );
    }
    bars
}

/// A thin progress bar `width` wide, filled `fraction` of the way.
pub(crate) fn bar(kit: &Kit, fraction: f32, width: f32) -> El {
    row()
        .w(width)
        .h(4.0)
        .radius(2.0)
        .fill(kit.c.layer_03)
        .child(
            el().h(4.0)
                .w(width * fraction.clamp(0.0, 1.0))
                .radius(2.0)
                .fill(kit.c.bg_accent),
        )
}

fn elapsed(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// A round icon button inside the capsule.
fn round(kit: &Kit, key: String, label: String, icon: &'static rune::Icon, accent: bool) -> El {
    el().key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .size(tap(28.0), tap(28.0))
        .center()
        .radius(14.0)
        .fill(if accent {
            kit.c.bg_accent
        } else {
            Color::TRANSPARENT
        })
        .hover(if accent { kit.c.bg_accent } else { kit.c.hover })
        .child(glyph(
            icon,
            14.0,
            if accent {
                kit.c.submit_icon
            } else {
                kit.c.icon_muted
            },
        ))
}

/// The capsule every state renders in.
fn capsule(kit: &Kit, tone_error: bool, key: String) -> El {
    row()
        .key(key)
        .h(32.0)
        .gap(6.0)
        .padding(2.0)
        .center_y()
        .radius(16.0)
        .min_w(0.0)
        .shrink()
        .fill(if tone_error {
            kit.c.danger.bg
        } else {
            kit.c.layer_02
        })
        .border(
            1.0,
            if tone_error {
                kit.c.danger.fg.alpha(0.24)
            } else {
                kit.c.border_muted
            },
        )
}

fn shortcut_help(state: &AppState, label: &str) -> String {
    match state.shortcut_label("composer.dictation") {
        Some(shortcut) => format!("{label} ({shortcut})"),
        None => label.to_owned(),
    }
}

/// The microphone button (T3's "Start voice input"); only while nothing is happening.
pub(crate) fn mic_button(state: &AppState, kit: &Kit, target: &Target) -> Option<El> {
    if !state.voice_available(target) || state.voice.state_for(target).phase != Phase::Idle {
        return None;
    }
    let label = t!("Start voice input");
    let target = target.clone();
    Some(
        el().key(format!("voice-start-{}", target_key(&target)))
            .role("button")
            .label(label.clone())
            .help(shortcut_help(state, &label))
            .focusable(true)
            .size(tap(32.0), tap(32.0))
            .center()
            .radius(16.0)
            .hover(kit.c.hover)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.voice_start(target.clone(), tx)
            })
            .child(glyph(&icons::MIC, 16.0, kit.c.icon_muted)),
    )
}

/// The capsule for a dictation in `target`: recording, transcribing, cleaning up, or failed.
pub(crate) fn pill(state: &AppState, kit: &Kit, target: &Target) -> Option<El> {
    let shown = state.voice.state_for(target);
    let key = target_key(target);
    match shown.phase {
        Phase::Idle => None,
        Phase::Error => Some(error_pill(state, kit, target, &shown)),
        phase => {
            let cancel_help = t!("Cancel voice input");
            let mut capsule = capsule(kit, false, format!("voice-pill-{key}")).child(
                round(
                    kit,
                    format!("voice-cancel-{key}"),
                    cancel_help.clone(),
                    &icons::CLOSE,
                    false,
                )
                .help(format!("{cancel_help} (Esc)"))
                .on_press(|state: &mut AppState| state.voice_cancel()),
            );
            let preparing = phase == Phase::Preparing;
            let recording_layout = preparing || phase == Phase::Recording;
            if recording_layout {
                let seconds = if preparing {
                    0
                } else {
                    state.voice.recording_seconds()
                };
                capsule = capsule
                    .child(el().size(8.0, 8.0).radius(4.0).fill(if preparing {
                        kit.c.text_faint
                    } else {
                        kit.c.danger.fg
                    }))
                    .child(
                        text(elapsed(seconds))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted),
                    )
                    .child(row().w(100.0).shrink().min_w(0.0).pr(6.0).child(waveform(
                        &if preparing {
                            [0.0; BARS]
                        } else {
                            state.voice.levels
                        },
                        kit,
                    )));
            } else {
                let label = if phase == Phase::PostProcessing {
                    t!("Cleaning up\u{2026}")
                } else {
                    t!("Transcribing\u{2026}")
                };
                capsule = capsule.child(
                    text(label)
                        .key(format!("voice-status-{key}"))
                        .role("status")
                        .font(kit.ty.ui)
                        .color(kit.c.text_muted)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate()
                        .px(8.0),
                );
            }
            if phase == Phase::PostProcessing {
                capsule = capsule.child(
                    el().key(format!("voice-skip-{key}"))
                        .role("button")
                        .label(t!(
                            "Skip",
                            context = "verb, skips cleaning up the transcript"
                        ))
                        .focusable(true)
                        .h(tap(28.0))
                        .px(10.0)
                        .center()
                        .radius(14.0)
                        .hover(kit.c.hover)
                        .on_press(|state: &mut AppState| state.voice_skip_cleanup())
                        .child(
                            text(t!(
                                "Skip",
                                context = "verb, skips cleaning up the transcript"
                            ))
                            .font(kit.ty.small_medium)
                            .color(kit.c.text_base),
                        ),
                );
            } else if recording_layout {
                let finish = t!("Finish voice input");
                let mut button = round(
                    kit,
                    format!("voice-finish-{key}"),
                    finish.clone(),
                    &icons::CHECK,
                    true,
                )
                .help(shortcut_help(state, &finish));
                if preparing {
                    button = button.opacity(0.5).disabled(true);
                } else {
                    button = button.on_press(|state: &mut AppState| state.voice_stop());
                }
                capsule = capsule.child(button);
            }
            Some(capsule)
        }
    }
}

fn error_pill(state: &AppState, kit: &Kit, target: &Target, shown: &State) -> El {
    let key = target_key(target);
    let message = shown
        .error
        .as_deref()
        .map_or_else(|| t!("Voice input failed"), localized);
    let (action_label, action_text) = match (shown.action, shown.code) {
        (Some(ErrorAction::Settings), _) => (t!("Open voice settings"), t!("Settings")),
        (_, Some(ErrorCode::TranscriptionFailed)) => (
            t!("Retry transcription"),
            t!("Retry", context = "verb, retries transcription"),
        ),
        _ => (t!("Record again"), t!("Record again")),
    };
    let settings = shown.action == Some(ErrorAction::Settings);
    let retry_target = target.clone();
    let dismiss = t!("Dismiss voice input error");
    let mut capsule = capsule(kit, true, format!("voice-error-{key}")).child(
        round(
            kit,
            format!("voice-dismiss-{key}"),
            dismiss,
            &icons::CLOSE,
            false,
        )
        .help(format!("{} (Esc)", t!("Dismiss")))
        .on_press(|state: &mut AppState| state.voice_cancel()),
    );
    capsule = capsule.child(
        row()
            .key(format!("voice-error-label-{key}"))
            .role("status")
            .label(message.clone())
            .help(message)
            .gap(6.0)
            .center_y()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .child(glyph(&icons::CIRCLE_ALERT, 14.0, kit.c.danger.fg))
            .child(
                text(error_label(shown.code))
                    .font(kit.ty.ui_medium)
                    .color(kit.c.danger.fg)
                    .truncate(),
            ),
    );
    if shown.action.is_some() {
        capsule = capsule.child(
            el().key(format!("voice-action-{key}"))
                .role("button")
                .label(action_label)
                .focusable(true)
                .h(tap(28.0))
                .px(12.0)
                .center()
                .radius(14.0)
                .border(1.0, kit.c.border_strong)
                .hover(kit.c.hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    if settings {
                        state.voice_cancel();
                        state.open_voice_settings();
                    } else {
                        state.voice_start(retry_target.clone(), tx);
                    }
                })
                .child(
                    text(action_text)
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base),
                ),
        );
    } else {
        capsule = capsule.child(el().w(6.0));
    }
    let _ = state;
    capsule
}

/// T3's "Live transcription" box: the words so far, the settled ones plain and the rest dim.
pub(crate) fn preview_box(state: &AppState, kit: &Kit, target: &Target) -> Option<El> {
    let (committed, tentative) = state.voice.preview_for(target)?;
    if committed.is_empty() && tentative.is_empty() {
        return None;
    }
    Some(
        col()
            .key(format!("voice-preview-{}", target_key(target)))
            .role("status")
            .label(t!("Live transcription"))
            .w_full()
            .max_h(128.0)
            // The words being spoken are at the end.
            .scroll(ScrollSpec::stick_bottom())
            .px(12.0)
            .py(8.0)
            .radius(kit.radius.lg)
            .fill(kit.c.layer_02)
            .border(1.0, kit.c.border_muted)
            .child(
                text(committed.clone())
                    .font(kit.ty.ui)
                    .color(kit.c.text_base)
                    .wrap(),
            )
            .child(
                text(tentative.clone())
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted)
                    .wrap(),
            ),
    )
}

/// The pill (when one is showing) and the button (when it is not), for a field's action row.
pub(crate) fn controls(state: &AppState, kit: &Kit, target: &Target) -> Vec<El> {
    pill(state, kit, target)
        .into_iter()
        .chain(mic_button(state, kit, target))
        .collect()
}
