# Annotate checks in a real window

The overlay (`crates/ochre-ui/src/annotate/overlay.js`) runs in the Browser tab's page, so it is
checked in a real window with protocol input events: no OS input, no cursor movement. Debug builds
only.

1. Serve this folder: `python -m http.server 8765 --bind 127.0.0.1` here.
2. `python mkann.py attach > script.json` (or `send`; `ANNOTATE_OUT=<dir>` is where `shot` steps save).
3. Start `ochre ui` on a throwaway `OCHRE_HOME` that has a thread, with
   `OCHRE_DEBUG_OPEN_BROWSER=http://127.0.0.1:8765/annotate.html` and
   `OCHRE_DEBUG_ANNOTATE=<script.json>`. Once the page shows, the debug driver presses the
   Annotate button, waits for the overlay and sends the script's `Input.dispatchMouseEvent`,
   `Input.insertText` and `Input.dispatchKeyEvent` calls; `{"shot": "<png>"}` saves a viewport
   capture (overlay included).
4. The window then shows the chip and the crop in the composer (or, after `send`, the sent
   message with T3's `<t3_context>` envelope in the thread).
