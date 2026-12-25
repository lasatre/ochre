//! The icon of the shortcuts that start this program. The taskbar shows it, not the window's,
//! once a shortcut and the window share an AppUserModelID.

use super::{shell, wide};
use std::path::{Path, PathBuf};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile, STGM_READWRITE,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, FOLDERID_UserPinned, IShellLinkW, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED,
    SHCNF_IDLIST, SHChangeNotify, SHGetKnownFolderPath, ShellLink,
};
use windows::core::{GUID, Interface, PCWSTR};

/// Which icons this may replace, and with what.
pub(crate) struct Change {
    /// The program the shortcuts start.
    pub exe: PathBuf,
    /// The folder this program keeps its own icon files in.
    pub ours: PathBuf,
    /// The file name of the icon the installer gives its shortcut.
    pub shipped: String,
    /// None is the program's own icon.
    pub icon: Option<PathBuf>,
}

fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

impl Change {
    /// The icon a shortcut with this target and icon should have instead, if any. One the user
    /// picked themselves stays.
    fn wanted(&self, target: &Path, now: &Path) -> Option<&Path> {
        if !same(target, &self.exe) {
            return None;
        }
        let ours = now.parent().is_some_and(|folder| same(folder, &self.ours));
        let Some(icon) = &self.icon else {
            return ours.then_some(&self.exe);
        };
        let shipped = now.as_os_str().is_empty()
            || same(now, &self.exe)
            || now
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(&self.shipped));
        ((ours || shipped) && !same(now, icon)).then_some(icon)
    }

    /// Whether the shortcut was changed. Needs COM on this thread.
    fn apply(&self, link: &Path) -> windows::core::Result<bool> {
        let text = |buffer: &[u16]| {
            let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
            PathBuf::from(String::from_utf16_lossy(&buffer[..end]))
        };
        let path = wide(&link.to_string_lossy());
        let (mut target, mut now, mut index) = ([0u16; 1024], [0u16; 1024], 0);
        // SAFETY: every string is NUL-terminated and every buffer outlives its call.
        unsafe {
            let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let file: IPersistFile = shell.cast()?;
            file.Load(PCWSTR(path.as_ptr()), STGM_READWRITE)?;
            shell.GetPath(&mut target, std::ptr::null_mut(), 0)?;
            shell.GetIconLocation(&mut now, &mut index)?;
            let Some(icon) = self.wanted(&text(&target), &text(&now)) else {
                return Ok(false);
            };
            shell.SetIconLocation(PCWSTR(wide(&icon.to_string_lossy()).as_ptr()), 0)?;
            file.Save(PCWSTR(path.as_ptr()), true)?;
        }
        Ok(true)
    }
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the string is Windows' own allocation, read before it is freed.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string();
        CoTaskMemFree(Some(path.as_ptr().cast()));
        Some(PathBuf::from(text.ok()?))
    }
}

/// Changes the shortcuts right in these folders and says how many changed. One that cannot be
/// read or written is left as it is.
fn set_in(folders: &[PathBuf], change: &Change) -> usize {
    folders
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flat_map(|entries| entries.flatten().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|kind| kind.eq_ignore_ascii_case("lnk"))
        })
        .filter(|path| change.apply(path).unwrap_or(false))
        .count()
}

pub(crate) fn set(change: Change) -> Result<(), String> {
    shell::on_shell_thread(move || {
        let folders: Vec<PathBuf> = [
            known_folder(&FOLDERID_Programs),
            known_folder(&FOLDERID_UserPinned).map(|pinned| pinned.join("TaskBar")),
        ]
        .into_iter()
        .flatten()
        .collect();
        if set_in(&folders, &change) > 0 {
            // The taskbar keeps the old icon after a notice about the shortcut alone.
            // SAFETY: this event takes no items.
            unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;

    const ID: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 5,
    };

    fn link() -> windows::core::Result<IShellLinkW> {
        // SAFETY: COM is ready on the shell thread these tests run on.
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
    }

    fn make(path: &Path, target: &Path, icon: &str) -> windows::core::Result<()> {
        let (path, target) = (
            wide(&path.to_string_lossy()),
            wide(&target.to_string_lossy()),
        );
        let link = link()?;
        // SAFETY: every string is NUL-terminated and outlives its call.
        unsafe {
            link.SetPath(PCWSTR(target.as_ptr()))?;
            link.SetIconLocation(PCWSTR(wide(icon).as_ptr()), 0)?;
            let store: IPropertyStore = link.cast()?;
            store.SetValue(&ID, &"lasatre.Ochre.Test".into())?;
            store.Commit()?;
            link.cast::<IPersistFile>()?
                .Save(PCWSTR(path.as_ptr()), true)
        }
    }

    /// The shortcut's icon and AppUserModelID.
    fn read(path: &Path) -> windows::core::Result<(String, String)> {
        let path = wide(&path.to_string_lossy());
        let (link, mut icon, mut index) = (link()?, [0u16; 1024], 0);
        // SAFETY: as above; the allocated string is read before it is freed.
        unsafe {
            link.cast::<IPersistFile>()?
                .Load(PCWSTR(path.as_ptr()), STGM_READWRITE)?;
            link.GetIconLocation(&mut icon, &mut index)?;
            let id = PropVariantToStringAlloc(&link.cast::<IPropertyStore>()?.GetValue(&ID)?)?;
            let text = id.to_string().unwrap_or_default();
            CoTaskMemFree(Some(id.as_ptr().cast()));
            let end = icon.iter().position(|c| *c == 0).unwrap_or(0);
            Ok((String::from_utf16_lossy(&icon[..end]), text))
        }
    }

    #[test]
    fn only_this_programs_own_icons_change_and_the_name_stays() {
        let dir = tempfile::tempdir().expect("a folder");
        let root = dir.path().to_path_buf();
        shell::on_shell_thread(move || {
            let (exe, other) = (root.join("ochre-app.exe"), root.join("other.exe"));
            std::fs::write(&exe, "").map_err(|e| e.to_string())?;
            std::fs::write(&other, "").map_err(|e| e.to_string())?;
            let shipped = r"C:\Installer\{1}\ochre.ico";
            let ours = root.join("icons");
            let old = ours.join("old.ico").to_string_lossy().into_owned();
            let new = ours.join("new.ico").to_string_lossy().into_owned();
            let own = exe.to_string_lossy().into_owned();
            // The shortcut's target and icon, then its icon with a theme's and without one.
            let cases = [
                ("installed", &exe, shipped, new.as_str(), own.as_str()),
                ("bare", &exe, "", &new, &own),
                ("the exe's", &exe, &own, &new, &own),
                ("themed", &exe, &old, &new, &own),
                ("picked", &exe, r"C:\my.ico", r"C:\my.ico", r"C:\my.ico"),
                ("another", &other, shipped, shipped, shipped),
            ];
            let links = root.join("links");
            std::fs::create_dir(&links).map_err(|e| e.to_string())?;
            let file = |name: &str| links.join(format!("{name}.lnk"));
            for (name, target, icon, ..) in &cases {
                make(&file(name), target, icon).map_err(|e| e.message())?;
            }
            let folders = [links.clone(), root.join("not there")];
            let change = |icon: Option<&str>| Change {
                exe: exe.clone(),
                ours: ours.clone(),
                shipped: "ochre.ico".into(),
                icon: icon.map(PathBuf::from),
            };
            assert_eq!(set_in(&folders, &change(Some(&new))), 4);
            assert_eq!(set_in(&folders, &change(Some(&new))), 0, "nothing to do");
            for (name, _, _, themed, _) in &cases {
                let (icon, id) = read(&file(name)).map_err(|e| e.message())?;
                assert_eq!(
                    (icon.as_str(), id.as_str()),
                    (*themed, "lasatre.Ochre.Test")
                );
            }
            assert_eq!(set_in(&folders, &change(None)), 4);
            assert_eq!(set_in(&folders, &change(None)), 0, "nothing to do");
            for (name, .., plain) in &cases {
                assert_eq!(read(&file(name)).map_err(|e| e.message())?.0, *plain);
            }
            Ok(())
        })
        .expect("COM");
    }
}
