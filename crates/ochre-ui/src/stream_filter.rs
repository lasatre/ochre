//! T3's `responseStreamingMode`: what of an agent's text, still being written, the timeline
//! shows. "Wait for the full response" shows none until the message is whole; "Show finished
//! paragraphs" shows each Markdown block once it ends, and everything once the agent has
//! paused for a moment, so text written before a long tool call does not look lost.

use std::time::Duration;

use ochre_core::ProjectId;
use ochre_engine::settings::ResponseStreaming;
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
        let shown = match self.response_streaming_of(project) {
            ResponseStreaming::Turn => return None,
            ResponseStreaming::Paragraph if stream.at.elapsed() >= IDLE_FLUSH => stream.text.len(),
            ResponseStreaming::Paragraph => {
                ochre_engine::assistant_streaming::ready_len(&stream.text)
            }
        };
        (shown > 0).then(|| stream.text[..shown].to_owned())
    }

    /// Wakes the window when a held message becomes due, once.
    pub(crate) fn stream_filter_tick(&mut self, tx: &mut Tx) -> bool {
        let Some(thread) = self.thread.as_ref().map(|t| t.summary.thread.id.clone()) else {
            return false;
        };
        let mut changed = false;
        for stream in self.streaming.values_mut() {
            if stream.thread_id != thread || stream.flushed {
                continue;
            }
            let elapsed = stream.at.elapsed();
            if elapsed >= IDLE_FLUSH {
                stream.flushed = true;
                changed = true;
            } else {
                tx.wake_after(IDLE_FLUSH - elapsed);
            }
        }
        changed
    }
}
