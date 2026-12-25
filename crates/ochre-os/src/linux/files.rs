//! Opening folders and showing files in the file manager of the desktop.

use std::path::Path;
use std::time::Duration;

use zbus::blocking::connection::Builder;

use super::bus::Service;
use super::entries::{self, Dirs, FOLDER};
use super::spawn;
use crate::file_manager::{Handler, Handlers};

const FILE_MANAGER: Service = Service {
    name: "org.freedesktop.FileManager1",
    path: "/org/freedesktop/FileManager1",
    interface: "org.freedesktop.FileManager1",
};
/// The bus may have to start the file manager first.
const PATIENCE: Duration = Duration::from_secs(8);

/// Who opens folders, named by its desktop entry.
pub(crate) fn registered() -> Handlers {
    let handler = entries::default_for(FOLDER, &Dirs::from_process())
        .map(|entry| Handler::Replacement {
            verb: "open".into(),
            program: Some(entry.file),
        })
        .unwrap_or_default();
    Handlers {
        folder: handler.clone(),
        drive: handler,
    }
}

pub(crate) fn open_folder(folder: &str) -> Result<(), String> {
    let dirs = Dirs::from_process();
    let program = entries::default_for(FOLDER, &dirs)
        .and_then(|entry| spawn::split(entry.command(folder), &dirs));
    match program {
        Some((program, args)) => spawn::detached(&program, &args, None).map_err(|e| e.to_string()),
        None => spawn::open(folder),
    }
}

/// Shows `item` selected in its folder, or its folder where no file manager can do that.
pub(crate) fn select(item: &str) -> Result<(), String> {
    let bus = Builder::session().and_then(|b| b.method_timeout(PATIENCE).build());
    if bus.is_ok_and(|bus| show(&bus, item).is_ok()) {
        return Ok(());
    }
    let parent = Path::new(item).parent().unwrap_or(Path::new("/"));
    open_folder(&parent.to_string_lossy())
}

fn show(bus: &zbus::blocking::Connection, item: &str) -> zbus::Result<()> {
    let items = vec![entries::file_uri(item)];
    // The second is a start-up id, which Ochre has none of here.
    FILE_MANAGER.call(bus, "ShowItems", &(items, ""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::bus::testing::Bus;
    use std::sync::mpsc::{Sender, channel};

    struct Fake(Sender<(Vec<String>, String)>);

    #[zbus::interface(name = "org.freedesktop.FileManager1")]
    impl Fake {
        fn show_items(&self, uris: Vec<String>, startup_id: String) {
            let _ = self.0.send((uris, startup_id));
        }
    }

    #[test]
    fn the_file_manager_is_asked_to_show_the_file() {
        let bus = Bus::start();
        assert!(show(&bus.connect(), "/x").is_err(), "nobody is there yet");
        let (send, asked) = channel();
        let _manager = bus
            .builder()
            .name(FILE_MANAGER.name)
            .and_then(|b| b.serve_at(FILE_MANAGER.path, Fake(send)))
            .and_then(|b| b.build())
            .expect("fake");
        show(&bus.connect(), "/home/me/a b's.txt").expect("shown");
        let (uris, _) = asked.recv_timeout(PATIENCE).expect("asked");
        assert_eq!(uris, ["file:///home/me/a%20b%27s.txt"]);
    }
}
