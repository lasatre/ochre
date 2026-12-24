//! rune-kit's `Dialog`, kept from under the window's own buttons: it centres itself in the whole
//! window with a fixed margin, so a tall one in a small window would reach into their corner.

use rune::El;
use rune_kit::Kit;

pub(crate) struct Dialog {
    kit: rune_kit::Dialog,
    open: bool,
    width: f32,
}

impl Dialog {
    pub(crate) fn new(key: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            kit: rune_kit::Dialog::new(key, title),
            open: false,
            // rune-kit's own.
            width: 480.0,
        }
    }

    pub(crate) fn open(mut self, open: bool) -> Self {
        self.open = open;
        self.with(|kit| kit.open(open))
    }

    pub(crate) fn description(self, description: impl Into<String>) -> Self {
        self.with(|kit| kit.description(description))
    }

    pub(crate) fn child(self, body: El) -> Self {
        self.with(|kit| kit.child(body))
    }

    pub(crate) fn width(mut self, width: f32) -> Self {
        self.width = width;
        self.with(|kit| kit.width(width))
    }

    pub(crate) fn fit(self) -> Self {
        self.with(rune_kit::Dialog::fit)
    }

    pub(crate) fn close_disabled(self, disabled: bool) -> Self {
        self.with(|kit| kit.close_disabled(disabled))
    }

    pub(crate) fn on_close<S: 'static>(self, f: impl Fn(&mut S) + Clone + 'static) -> Self {
        self.with(|kit| kit.on_close(f))
    }

    pub(crate) fn build(self, kit: &Kit, overlays: &mut Vec<El>) {
        self.kit.build(kit, overlays);
        // The scrim, then the layer that centres the panel.
        if self.open
            && let Some(top) = crate::frame::dialog_top(self.width)
            && let Some(layer) = overlays.pop()
        {
            overlays.push(layer.pt(top));
        }
    }

    fn with(mut self, f: impl FnOnce(rune_kit::Dialog) -> rune_kit::Dialog) -> Self {
        self.kit = f(self.kit);
        self
    }
}
