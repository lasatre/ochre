//! The shell calls behind [`crate::file_manager`]: a verb of a folder, an Explorer window with an
//! item selected, and what the registry says of the class.

use windows::Win32::Foundation::{ERROR_SUCCESS, HINSTANCE};
use windows::Win32::Storage::FileSystem::{
    FILE_VER_GET_LOCALISED, GetFileVersionInfoExW, GetFileVersionInfoSizeExW, VerQueryValueW,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    IServiceProvider, IServiceProvider_Impl,
};
use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::CREATE_BREAKAWAY_FROM_JOB;
use windows::Win32::UI::Shell::{
    ICreateProcessInputs, ICreatingProcess, ICreatingProcess_Impl, ILFree,
    SEE_MASK_FLAG_HINST_IS_SITE, SEE_MASK_FLAG_LOG_USAGE, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC,
    SHELLEXECUTEINFOW, SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{SHOW_WINDOW_CMD, SW_SHOWNORMAL};
use windows::core::{GUID, HRESULT, IUnknown, IUnknownImpl, Interface, PCWSTR, Ref, implement};

/// A string value below `HKEY_CLASSES_ROOT` (`""` is the default one), its `%VARIABLES%` expanded.
pub(crate) fn class_value(key: &str, value: &str) -> Option<String> {
    let (key, value) = (super::wide(key), super::wide(value));
    let mut buffer = vec![0u16; 2048];
    let mut size = (buffer.len() * 2) as u32;
    // SAFETY: both names are NUL-terminated and live; `buffer` holds `size` bytes, and `size` is a
    // live out-parameter.
    let read = unsafe {
        RegGetValueW(
            HKEY_CLASSES_ROOT,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if read != ERROR_SUCCESS {
        return None;
    }
    let end = buffer.iter().position(|c| *c == 0)?;
    Some(String::from_utf16_lossy(&buffer[..end]))
}

/// The name the program at `path` gives itself: the description in its version information, in the
/// user's language where it has one.
pub(crate) fn app_name(path: &str) -> Option<String> {
    let path = super::wide(path);
    let flags = FILE_VER_GET_LOCALISED;
    let mut unused = 0;
    // SAFETY: `path` is NUL-terminated and outlives the calls; `data` has the size asked for.
    let data = unsafe {
        let size = GetFileVersionInfoSizeExW(flags, PCWSTR(path.as_ptr()), &mut unused);
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoExW(
            flags,
            PCWSTR(path.as_ptr()),
            None,
            size,
            data.as_mut_ptr().cast(),
        )
        .ok()?;
        data
    };
    let value = |key: &str| -> Option<&[u8]> {
        let key = super::wide(key);
        let (mut at, mut size) = (std::ptr::null_mut(), 0u32);
        // SAFETY: `data` is a version block and `key` NUL-terminated; both outlive the call.
        let found = unsafe {
            VerQueryValueW(
                data.as_ptr().cast(),
                PCWSTR(key.as_ptr()),
                &mut at,
                &mut size,
            )
        };
        let start = (at as usize).checked_sub(data.as_ptr() as usize)?;
        found.as_bool().then(|| data.get(start..))?.map(|rest| {
            // Texts are counted in 16-bit units, the table in bytes; both end inside the block.
            &rest[..rest.len().min(size as usize * 2)]
        })
    };
    let table = value(r"\VarFileInfo\Translation")?;
    let unit = |bytes: &[u8]| u16::from_le_bytes([bytes[0], bytes[1]]);
    let (language, codepage) = (unit(table.get(..2)?), unit(table.get(2..4)?));
    let text = value(&format!(
        r"\StringFileInfo\{language:04x}{codepage:04x}\FileDescription"
    ))?;
    let units = text
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b));
    let name = String::from_utf16_lossy(&units.take_while(|u| *u != 0).collect::<Vec<_>>());
    Some(name.trim().to_owned()).filter(|name| !name.is_empty())
}

/// Runs `work` on a thread of its own that has COM as shell extensions expect it, and waits.
pub(super) fn on_shell_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    std::thread::Builder::new()
        .name("ochre-shell".into())
        .spawn(move || {
            // SAFETY: this thread is new, so the apartment is ours to choose; it is left below.
            let ready =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            ready.ok().map_err(|e| e.message())?;
            let done = work();
            // SAFETY: paired with the successful CoInitializeEx above, after the last COM call.
            unsafe { CoUninitialize() };
            done
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "the shell call failed".to_owned())?
}

/// The site a launch asks how to start the program: outside Ochre's job object, which ends every
/// process in it when Ochre exits.
#[implement(IServiceProvider, ICreatingProcess)]
struct OutliveOchre;

impl IServiceProvider_Impl for OutliveOchre_Impl {
    fn QueryService(
        &self,
        service: *const GUID,
        riid: *const GUID,
        object: *mut *mut core::ffi::c_void,
    ) -> windows::core::Result<()> {
        // SAFETY: the shell passes a live id (`SID_ExecuteCreatingProcess` is the interface's own).
        if unsafe { service.as_ref() } != Some(&ICreatingProcess::IID) {
            return Err(HRESULT(0x8000_4002_u32 as i32).into());
        }
        let site: ICreatingProcess = self.to_object().to_interface();
        // SAFETY: `riid` and `object` are the caller's, as `QueryInterface` takes them.
        unsafe { site.query(riid, object).ok() }
    }
}

impl ICreatingProcess_Impl for OutliveOchre_Impl {
    fn OnCreating(&self, inputs: Ref<ICreateProcessInputs>) -> windows::core::Result<()> {
        // SAFETY: the shell's own object, live for this call.
        unsafe { inputs.ok()?.AddCreateFlags(CREATE_BREAKAWAY_FROM_JOB.0) }
    }
}

struct Execute {
    verb: Option<String>,
    file: String,
    parameters: Option<String>,
    show: SHOW_WINDOW_CMD,
    extra_mask: u32,
}

fn shell_execute(ask: &Execute, outlive: bool) -> windows::core::Result<SHELLEXECUTEINFOW> {
    let verb = ask.verb.as_deref().map(super::wide);
    let file = super::wide(&ask.file);
    let parameters = ask.parameters.as_deref().map(super::wide);
    let pointer = |text: &Option<Vec<u16>>| {
        text.as_ref()
            .map_or_else(PCWSTR::null, |t| PCWSTR(t.as_ptr()))
    };
    let site: IUnknown = OutliveOchre.into();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        // The thread has no message loop and ends soon, so the call must be done when it returns.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_FLAG_LOG_USAGE | ask.extra_mask,
        lpVerb: pointer(&verb),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: pointer(&parameters),
        nShow: ask.show.0,
        ..Default::default()
    };
    if outlive {
        info.fMask |= SEE_MASK_FLAG_HINST_IS_SITE;
        info.hInstApp = HINSTANCE(site.as_raw());
    }
    // SAFETY: `info` is of the size it says; its strings and the site outlive the call.
    unsafe { ShellExecuteExW(&mut info)? };
    Ok(info)
}

/// Asks `path` for `verb` (`None`: its default one).
pub(crate) fn run_verb(verb: Option<String>, path: String) -> Result<(), String> {
    on_shell_thread(move || {
        let ask = Execute {
            verb,
            file: path,
            parameters: None,
            show: SW_SHOWNORMAL,
            extra_mask: 0,
        };
        // A job that allows no breakaway refuses the first way.
        shell_execute(&ask, true)
            .or_else(|_| shell_execute(&ask, false))
            .map(|_| ())
            .map_err(|e| e.message())
    })
}

/// Opens an Explorer window with the item at `path` selected.
pub(crate) fn select(path: String) -> Result<(), String> {
    on_shell_thread(move || {
        let wide = super::wide(&path);
        let mut item = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated; `item` is a live out-parameter, freed below. With no
        // children named, the call selects the item itself in its parent folder.
        unsafe {
            SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut item, 0, None)
                .map_err(|e| e.message())?;
            let shown = SHOpenFolderAndSelectItems(item, None, 0);
            ILFree(Some(item));
            shown.map_err(|e| e.message())
        }
    })
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    use windows::Win32::UI::Shell::SEE_MASK_NOCLOSEPROCESS;
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    #[test]
    fn the_registry_answers_for_a_class_every_windows_has() {
        assert!(class_value(r"Folder\shell\open\command", "").is_some());
        assert_eq!(class_value(r"Folder\no-such-key", ""), None);
    }

    /// A program started through the shell must not end with the job Ochre is in. It runs hidden.
    #[test]
    fn a_program_the_shell_starts_leaves_the_job() {
        // SAFETY: plain calls on handles this test owns; the job kills nothing when it closes.
        let job = unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null()).unwrap();
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
            .unwrap();
            if AssignProcessToJobObject(job, GetCurrentProcess()).is_err() {
                // The test itself runs in a job that cannot be nested: nothing to check here.
                return;
            }
            job.0 as isize
        };
        let in_job = |outlive: bool| {
            on_shell_thread(move || {
                let ask = Execute {
                    verb: Some("open".into()),
                    file: r"C:\Windows\System32\cmd.exe".into(),
                    parameters: Some("/d /c exit".into()),
                    show: SW_HIDE,
                    extra_mask: SEE_MASK_NOCLOSEPROCESS,
                };
                let started = shell_execute(&ask, outlive).map_err(|e| e.message())?;
                let mut inside = windows::core::BOOL::default();
                // SAFETY: the shell handed over the process handle, closed here once.
                unsafe {
                    IsProcessInJob(
                        started.hProcess,
                        Some(HANDLE(job as *mut core::ffi::c_void)),
                        &mut inside,
                    )
                    .map_err(|e| e.message())?;
                    let _ = CloseHandle(started.hProcess);
                }
                Ok(inside.as_bool())
            })
        };
        assert_eq!(
            in_job(false),
            Ok(true),
            "the job holds what is started in it"
        );
        match in_job(true) {
            Ok(inside) => assert!(!inside, "the site's flag took the program out"),
            // An outer job without breakaway refuses it, and `run_verb` starts it inside.
            Err(refused) => eprintln!("no breakaway here: {refused}"),
        }
    }

    #[test]
    fn a_missing_path_is_an_error_and_opens_nothing() {
        assert!(run_verb(Some("open".into()), r"C:\no\such\folder".into()).is_err());
        assert!(select(r"C:\no\such\file.txt".into()).is_err());
    }
}
