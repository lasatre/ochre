//! The browser build's stand-in for voice input (ADR-031): the dictation engine (`ochre-voice`:
//! microphone capture, Whisper, model downloads) is native only, so on wasm32 the four voice
//! modules are these empty shells with the same names. Nothing dictates, no microphone button
//! or pill is drawn and the Voice page is blank; `Capabilities::dictation` tells the surfaces
//! that read it. Dictation in a browser is a later step (`getUserMedia` and `voice_transcribe`).

pub(crate) mod voice_ui {
    use rune::{KeyEvent, Tx};

    use crate::app::AppState;
    use crate::composer::Pane;

    /// The text field a dictation would write into.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) enum Target {
        Composer(Pane),
        Cite,
        Review,
        PrComment(String),
        PrReview(String),
        PrLine(String),
        IssueComment(String),
        #[allow(dead_code, reason = "the real Target has it")]
        ModelTest,
    }

    /// Nothing reports on a dictation that cannot start.
    pub(crate) enum Message {}

    pub(crate) struct Voice;

    impl Voice {
        pub(crate) fn new(_home: &std::path::Path) -> Self {
            Self
        }

        pub(crate) fn active(&self) -> bool {
            false
        }
    }

    impl AppState {
        pub(crate) fn voice_message(&mut self, message: Message, _tx: &mut Tx) {
            match message {}
        }

        pub(crate) fn voice_tick(&mut self, _clock: f64, _tx: &mut Tx) -> bool {
            false
        }

        pub(crate) fn voice_key(&mut self, _event: &KeyEvent, _tx: &mut Tx) -> bool {
            false
        }

        pub(crate) fn voice_note_key(&self, _event: &KeyEvent) {}

        pub(crate) fn voice_shortcut(&mut self, _tx: &mut Tx) -> bool {
            false
        }

        pub(crate) fn voice_queue(&mut self, _target: &Target, _send: bool) -> bool {
            false
        }

        pub(crate) fn voice_queue_submission(
            &mut self,
            _pane: &Pane,
            _how: crate::composer::SendAs,
        ) -> bool {
            false
        }

        pub(crate) fn voice_freezes(&self, _pane: &Pane) -> bool {
            false
        }

        pub(crate) fn voice_cancel(&mut self) {}

        /// A setting of the voice page's, saved (read aloud has its own on every surface).
        pub(crate) fn voice_save(
            &mut self,
            change: impl FnOnce(&mut ochre_wire::voice::VoiceSettings),
        ) {
            change(&mut self.settings.voice);
            self.save_settings();
        }

        pub(crate) fn voice_page_opened(&mut self) {}

        pub(crate) fn refresh_voice_microphones(&mut self) {}
    }
}

pub(crate) mod voice_pill {
    use rune::El;
    use rune_kit::Kit;

    use super::voice_ui::Target;
    use crate::app::AppState;

    pub(crate) fn mic_button(_state: &AppState, _kit: &Kit, _target: &Target) -> Option<El> {
        None
    }

    pub(crate) fn pill(_state: &AppState, _kit: &Kit, _target: &Target) -> Option<El> {
        None
    }

    pub(crate) fn preview_box(_state: &AppState, _kit: &Kit, _target: &Target) -> Option<El> {
        None
    }

    pub(crate) fn controls(_state: &AppState, _kit: &Kit, _target: &Target) -> Vec<El> {
        Vec::new()
    }
}

pub(crate) mod voice_page {
    use rune::{El, col};
    use rune_kit::Kit;

    use crate::app::AppState;

    pub(crate) fn page(_state: &AppState, _kit: &Kit) -> El {
        col()
    }
}

pub(crate) mod voice_dialogs {
    use rune::El;
    use rune_kit::Kit;

    use crate::app::AppState;

    pub(crate) fn setup_dialog(_state: &AppState, _kit: &Kit, _overlays: &mut Vec<El>) {}

    pub(crate) fn cloud_dialog(_state: &AppState, _kit: &Kit, _overlays: &mut Vec<El>) {}
}
