//! Chrome for Testing for a system without a Chromium: Google's own headless build, downloaded
//! after a click into Ochre's data folder.

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use crate::Install;

const VERSIONS: &str = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
/// The only place a build may come from.
const BUCKET: &str = "https://storage.googleapis.com/chrome-for-testing-public/";
const PROGRAM: &str = "chrome-headless-shell";
/// Far above any build, far below a full disk.
const LARGEST: u64 = 2 << 30;

/// The downloaded browser, the newest when there are several.
pub fn installed(downloads: &Path) -> Option<PathBuf> {
    let mut found: Vec<(Vec<u32>, PathBuf)> = std::fs::read_dir(downloads)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let version = entry.file_name().to_string_lossy().into_owned();
            let numbers: Option<Vec<u32>> = version.split('.').map(|n| n.parse().ok()).collect();
            let program = entry.path().join(PROGRAM);
            program.is_file().then_some((numbers?, program))
        })
        .collect();
    found.sort();
    found.pop().map(|(_, program)| program)
}

/// What Google calls this machine, when it has a build for it.
fn platform() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Some("linux64"),
        "aarch64" => Some("linux-arm64"),
        _ => None,
    }
}

/// The version and address of the stable build in Google's list.
fn stable(list: &Value, platform: &str) -> Option<(String, String)> {
    let stable = &list["channels"]["Stable"];
    let version = stable["version"].as_str()?;
    if version.is_empty() || !version.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let url = stable["downloads"][PROGRAM]
        .as_array()?
        .iter()
        .find(|d| d["platform"] == platform)?["url"]
        .as_str()?;
    url.starts_with(BUCKET)
        .then(|| (version.to_owned(), url.to_owned()))
}

/// Downloads the browser on a thread of its own; `state` follows it and `wake` tells the window.
pub fn start(downloads: PathBuf, state: Arc<Mutex<Install>>, wake: Arc<dyn Fn() + Send + Sync>) {
    let tell = move |now: Install| {
        *state.lock().unwrap_or_else(|e| e.into_inner()) = now;
        wake();
    };
    tell(Install::Running { done: 0, total: 0 });
    std::thread::spawn(move || {
        tell(match run(&downloads, &tell) {
            Ok(()) => Install::Idle,
            Err(reason) => Install::Failed(reason),
        });
    });
}

fn run(downloads: &Path, tell: &dyn Fn(Install)) -> Result<(), String> {
    let platform = platform().ok_or("Google has no build for this kind of processor")?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build()
        .into();
    let say = |e: &dyn std::fmt::Display| e.to_string();
    let list = agent
        .get(VERSIONS)
        .call()
        .map_err(|e| say(&e))?
        .into_body()
        .read_to_vec()
        .map_err(|e| say(&e))?;
    let list: Value = serde_json::from_slice(&list).map_err(|e| say(&e))?;
    let (version, url) = stable(&list, platform).ok_or("Google's list names no stable build")?;

    std::fs::create_dir_all(downloads).map_err(|e| say(&e))?;
    let work = downloads.join(format!(".download-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| say(&e))?;
    let done = (|| {
        let archive = work.join("browser.zip");
        let response = agent.get(&url).call().map_err(|e| say(&e))?;
        let header = |name: &str| {
            response
                .headers()
                .get_all(name)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .collect::<Vec<_>>()
                .join(",")
        };
        let total: u64 = header("content-length").parse().unwrap_or(0);
        let sum = published_crc32c(&header("x-goog-hash"));
        let file = std::fs::File::create(&archive).map_err(|e| say(&e))?;
        let (size, crc) = copy(
            &mut response.into_body().into_reader(),
            &mut std::io::BufWriter::new(file),
            |done| tell(Install::Running { done, total }),
        )
        .map_err(|e| say(&e))?;
        if total != 0 && size != total {
            return Err(format!("the download stopped at {size} of {total} bytes"));
        }
        if sum.is_some_and(|sum| sum != crc) {
            return Err("the download does not match Google's checksum".to_owned());
        }
        let unpacked = work.join("unpacked");
        super::unzip::unpack(&archive, &unpacked)?;
        // The archive holds one folder, `chrome-headless-shell-linux64`.
        let inner = unpacked.join(format!("{PROGRAM}-{platform}"));
        if !inner.join(PROGRAM).is_file() {
            return Err("the download has no browser in it".to_owned());
        }
        let home = downloads.join(&version);
        let _ = std::fs::remove_dir_all(&home);
        std::fs::rename(&inner, &home).map_err(|e| say(&e))
    })();
    let _ = std::fs::remove_dir_all(&work);
    done
}

/// Copies everything, telling how far it is about every megabyte; the size and the CRC32C.
fn copy(
    from: &mut dyn Read,
    to: &mut dyn Write,
    told: impl Fn(u64),
) -> std::io::Result<(u64, u32)> {
    let mut buffer = vec![0u8; 256 * 1024];
    let (mut size, mut crc, mut next) = (0u64, !0u32, 0u64);
    let table = crc32c_table();
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        for byte in &buffer[..read] {
            crc = table[((crc ^ u32::from(*byte)) & 0xff) as usize] ^ (crc >> 8);
        }
        to.write_all(&buffer[..read])?;
        size += read as u64;
        if size > LARGEST {
            return Err(std::io::Error::other("the download is far too large"));
        }
        if size >= next {
            told(size);
            next = size + (1 << 20);
        }
    }
    to.flush()?;
    Ok((size, !crc))
}

fn crc32c_table() -> [u32; 256] {
    std::array::from_fn(|i| {
        (0..8).fold(i as u32, |c, _| {
            if c & 1 == 1 {
                (c >> 1) ^ 0x82f6_3b78
            } else {
                c >> 1
            }
        })
    })
}

/// The CRC32C in `crc32c=O/kYGg==,md5=...`, as Google's storage sends it.
fn published_crc32c(header: &str) -> Option<u32> {
    use base64::Engine;
    let text = header
        .split(',')
        .find_map(|part| part.trim().strip_prefix("crc32c="))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(text)
        .ok()?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

/// A path in an archive as one below the folder it is unpacked to; none when it leaves it.
pub(super) fn inside(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    (!name.is_empty()
        && !name.contains('\\')
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)))
    .then(|| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_checksum_is_the_one_google_publishes() {
        let mut out = Vec::new();
        let (size, crc) = copy(&mut &b"123456789"[..], &mut out, |_| {}).expect("copies");
        assert_eq!(
            (size, crc, out.as_slice()),
            (9, 0xe306_9283, &b"123456789"[..])
        );
        assert_eq!(
            published_crc32c("md5=x==, crc32c=4waSgw=="),
            Some(0xe306_9283)
        );
        assert_eq!(published_crc32c("md5=x=="), None);
    }

    #[test]
    fn only_a_stable_build_from_googles_bucket_is_taken() {
        let list = |version: &str, url: &str| {
            json!({"channels": {"Stable": {"version": version, "downloads": {
                PROGRAM: [{"platform": "linux64", "url": url}]}}}})
        };
        let good = format!("{BUCKET}1.2.3.4/linux64/x.zip");
        assert_eq!(
            stable(&list("1.2.3.4", &good), "linux64"),
            Some(("1.2.3.4".to_owned(), good.clone()))
        );
        assert_eq!(stable(&list("../../x", &good), "linux64"), None);
        assert_eq!(
            stable(&list("1.2", "https://example.com/x.zip"), "linux64"),
            None
        );
        assert_eq!(stable(&list("1.2.3.4", &good), "riscv"), None);
    }

    #[test]
    fn the_newest_download_is_the_one_that_runs() {
        let dir = tempfile::tempdir().expect("dir");
        for version in ["99.0.1.2", "159.0.8154.112", ".download-7"] {
            let home = dir.path().join(version);
            std::fs::create_dir_all(&home).expect("dir");
            std::fs::write(home.join(PROGRAM), "").expect("file");
        }
        assert_eq!(
            installed(dir.path()),
            Some(dir.path().join("159.0.8154.112").join(PROGRAM))
        );
        assert_eq!(installed(&dir.path().join("none")), None);
    }

    #[test]
    fn names_that_leave_the_folder_are_refused() {
        assert!(inside("a/b.so").is_some());
        for name in ["", "../x", "a/../../x", "/etc/x", "a\\..\\x"] {
            assert_eq!(inside(name), None, "{name}");
        }
    }
}
