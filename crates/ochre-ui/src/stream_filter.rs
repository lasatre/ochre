//! T3's `responseStreamingMode`: what of an agent's text, still being written, the timeline
//! shows. "Wait for the full response" shows none until the message is whole; "Show finished
//! paragraphs" shows each Markdown block once it ends, and everything once the agent has
//! paused for a moment, so text written before a long tool call does not look lost.

use std::time::Duration;

use ochre_core::{ItemId, ProjectId, ThreadId};
use ochre_wire::settings::ResponseStreaming;
use rune::Tx;

use crate::app::{AppState, StreamingText};

/// T3's `ASSISTANT_IDLE_FLUSH_MS`.
const IDLE_FLUSH: Duration = Duration::from_millis(800);

impl AppState {
    fn response_streaming_of(&self, project: &ProjectId) -> ResponseStreaming {
        self.settings
            .project_overrides
            .get(project.as_str())
            .and_then(|o| o.response_streaming)
            .unwrap_or(self.settings.response_streaming)
    }

    /// The part of a streaming message to show now, `None` while none of it is due.
    pub(crate) fn streamed_text(
        &self,
        stream: &StreamingText,
        project: &ProjectId,
    ) -> Option<String> {
        let shown = self.streamed_len(stream, project);
        (shown > 0).then(|| stream.text[..shown].to_owned())
    }

    fn streamed_len(&self, stream: &StreamingText, project: &ProjectId) -> usize {
        match self.response_streaming_of(project) {
            ResponseStreaming::Turn => 0,
            ResponseStreaming::Paragraph if stream.at.elapsed() >= IDLE_FLUSH => stream.text.len(),
            ResponseStreaming::Paragraph => crate::assistant_streaming::ready_len(&stream.text),
        }
    }

    /// Takes a piece of a message being written. `false` when none of it shows yet: an agent
    /// sends dozens a second, and a frame for each would draw the same window again.
    pub(crate) fn stream_piece(
        &mut self,
        thread_id: ThreadId,
        item_id: ItemId,
        piece: &str,
        tx: &mut Tx,
    ) -> bool {
        let project = self
            .thread
            .iter()
            .map(|t| &t.summary)
            .chain(&self.threads)
            .find(|s| s.thread.id == thread_id)
            .map(|s| s.thread.project_id.clone());
        let mut stream = self
            .streaming
            .remove(&item_id)
            .unwrap_or_else(|| StreamingText {
                thread_id,
                text: String::new(),
                at: ochre_core::time::Instant::now(),
                flushed: false,
                wake: 0.0,
            });
        let len = |stream: &StreamingText| project.as_ref().map(|p| self.streamed_len(stream, p));
        let before = len(&stream);
        stream.text.push_str(piece);
        stream.at = ochre_core::time::Instant::now();
        stream.flushed = false;
        let after = len(&stream);
        self.streaming.insert(item_id, stream);
        self.stream_filter_tick(tx);
        after.is_none() || before != after
    }

    /// Wakes the window when a held message becomes due, once.
    pub(crate) fn stream_filter_tick(&mut self, tx: &mut Tx) -> bool {
        let Some(thread) = self.thread.as_ref().map(|t| t.summary.thread.id.clone()) else {
            return false;
        };
        let mut changed = false;
        let clock = self.clock;
        for stream in self.streaming.values_mut() {
            if stream.thread_id != thread || stream.flushed {
                continue;
            }
            let elapsed = stream.at.elapsed();
            if elapsed >= IDLE_FLUSH {
                stream.flushed = true;
                changed = true;
            } else {
                crate::app::wake_every(
                    clock,
                    &mut stream.wake,
                    (IDLE_FLUSH - elapsed).as_secs_f64(),
                    tx,
                );
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_piece_that_shows_something_draws_the_window() {
        let mut state = crate::palette::tests::state_with_threads();
        state.settings.response_streaming = ResponseStreaming::Paragraph;
        let thread = state.threads[0].thread.id.clone();
        state.thread = Some(ochre_wire::ThreadView {
            summary: state.threads[0].clone(),
            turns: Vec::new(),
            items: Vec::new(),
            requests: Vec::new(),
        });
        let mut tx = Tx::default();
        let mut piece = |text: &str| state.stream_piece(thread.clone(), "a".into(), text, &mut tx);
        assert!(!piece("The first "));
        assert!(!piece("words"));
        assert!(piece(" of it.\n\n"), "a finished paragraph shows");
        assert!(!piece("And the "));
        assert!(!piece("next"));
        // After the pause all of it showed, so what comes next changes the window again.
        let stream = state.streaming.get_mut(&ItemId::from("a")).expect("it");
        assert!(stream.wake > 0.0, "the pause is watched for");
        stream.at -= IDLE_FLUSH;
        let mut tx = Tx::default();
        assert!(state.stream_piece(thread, "a".into(), " one", &mut tx));
    }
}
