//! Opening what the host names. Every link it sent goes through [`AppState::open_host_url`] and
//! only from a click: the platform says whether it may, which a paired machine's narrows to web
//! addresses elsewhere (`platform/machine.rs`).

use ochre_i18n::t;
use rune::Tx;

use crate::app::AppState;
use crate::platform::LinkRefused;

impl LinkRefused {
    fn why(self) -> String {
        match self {
            Self::NotWeb => {
                t!("Only web addresses can be opened from another machine.")
            }
            Self::ThisComputer => t!(
                "This address is on the other machine. Opened here, it would reach this computer instead."
            ),
        }
    }
}

impl AppState {
    /// Opens a link of the host's in the system's browser, or says why not.
    pub(crate) fn open_host_url(&mut self, url: &str, tx: &mut Tx) {
        if let Err(why) = self.try_host_url(url, tx) {
            self.toast(
                t!("Unable to open link"),
                Some(why),
                true,
                ochre_wire::source_control::Cta::None,
            );
        }
    }

    /// [`Self::open_host_url`] for a caller with words of its own.
    pub(crate) fn try_host_url(&self, url: &str, tx: &mut Tx) -> Result<(), String> {
        let url = self.platform.host_link(url).map_err(LinkRefused::why)?;
        tx.open_url(&url).map_err(|e| e.to_string())
    }
}
