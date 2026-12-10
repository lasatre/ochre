//! The Whisper model catalog and the store that downloads, verifies and links them.
//!
//! T3 offers about sixty GGUF models for `transcribe-cpp`, which is not a Rust-buildable
//! dependency and whose licence for redistribution is unclear. Ochre runs whisper.cpp through
//! `whisper-rs` instead, so its catalog is a short list of Whisper `ggml` files from
//! `ggerganov/whisper.cpp` on Hugging Face, each pinned to one repository revision, with the
//! size and SHA-256 Hugging Face reports for it. The store follows T3's `SpeechModelStore.ts`:
//! a `.part` file that is verified before it is renamed, resumed within a download, reused from
//! the Hugging Face cache, or taken from a file the person already has.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::language::{Languages, WHISPER_LANGUAGES};

/// The repository every catalog file comes from, and the revision they are pinned to.
pub const REPOSITORY: &str = "ggerganov/whisper.cpp";
pub const REVISION: &str = "5359861c739e955e79d9a303bcbc70fb988958b1";
/// The model first-run setup and a fresh install select.
pub const DEFAULT_MODEL_ID: &str = "ggml-small-q5_1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Coverage {
    English,
    Many,
}

/// One downloadable model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub repository: String,
    pub revision: String,
    pub filename: String,
    pub name: String,
    pub description: String,
    pub size: u64,
    pub sha256: String,
    pub languages: Vec<String>,
    pub recommended: bool,
    /// Whisper's translate task: every multilingual model but the turbo ones.
    pub supports_translation: bool,
    /// The live preview re-reads the growing recording, which any model can do.
    pub supports_streaming: bool,
    pub supports_language_detection: bool,
}

impl Model {
    pub fn languages(&self) -> Languages {
        Languages {
            languages: self.languages.clone(),
            supports_detection: self.supports_language_detection,
        }
    }

    /// Where the file comes from.
    pub fn url(&self, base: &str) -> String {
        format!(
            "{base}/{}/resolve/{}/{}",
            self.repository, self.revision, self.filename
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn entry(
    id: &str,
    filename: &str,
    name: &str,
    description: &str,
    size: u64,
    sha256: &str,
    coverage: Coverage,
    recommended: bool,
    supports_translation: bool,
) -> Model {
    let many = coverage == Coverage::Many;
    Model {
        id: id.into(),
        repository: REPOSITORY.into(),
        revision: REVISION.into(),
        filename: filename.into(),
        name: name.into(),
        description: description.into(),
        size,
        sha256: sha256.into(),
        languages: if many {
            WHISPER_LANGUAGES
                .iter()
                .map(|(code, _)| (*code).to_owned())
                .collect()
        } else {
            vec!["en".into()]
        },
        recommended,
        supports_translation,
        supports_streaming: true,
        supports_language_detection: many,
    }
}

/// The catalog, in the order the Models list shows it before sorting.
pub fn catalog() -> Vec<Model> {
    vec![
        entry(
            "ggml-tiny.en",
            "ggml-tiny.en.bin",
            "Whisper Tiny English",
            "Fastest; short English phrases on a slow computer",
            77704715,
            "921e4cf8686fdd993dcd081a5da5b6c365bfde1162e72b08d75ac75289920b1f",
            Coverage::English,
            false,
            false,
        ),
        entry(
            "ggml-tiny",
            "ggml-tiny.bin",
            "Whisper Tiny",
            "Fastest; short phrases in many languages",
            77691713,
            "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21",
            Coverage::Many,
            false,
            true,
        ),
        entry(
            "ggml-base.en",
            "ggml-base.en.bin",
            "Whisper Base English",
            "Fast and light for English dictation",
            147964211,
            "a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002",
            Coverage::English,
            false,
            false,
        ),
        entry(
            "ggml-base",
            "ggml-base.bin",
            "Whisper Base",
            "Fast and light, many languages",
            147951465,
            "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
            Coverage::Many,
            false,
            true,
        ),
        entry(
            "ggml-small.en-q5_1",
            "ggml-small.en-q5_1.bin",
            "Whisper Small English (compact)",
            "Good accuracy for English at a small size",
            190098681,
            "bfdff4894dcb76bbf647d56263ea2a96645423f1669176f4844a1bf8e478ad30",
            Coverage::English,
            false,
            false,
        ),
        entry(
            "ggml-small-q5_1",
            "ggml-small-q5_1.bin",
            "Whisper Small (compact)",
            "Best all-around choice: good accuracy in many languages at a small size",
            190085487,
            "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
            Coverage::Many,
            true,
            true,
        ),
        entry(
            "ggml-medium-q5_0",
            "ggml-medium-q5_0.bin",
            "Whisper Medium (compact)",
            "More accurate, slower on a processor",
            539212467,
            "19fea4b380c3a618ec4723c3eef2eb785ffba0d0538cf43f8f235e7b3b34220f",
            Coverage::Many,
            false,
            true,
        ),
        entry(
            "ggml-large-v3-turbo-q5_0",
            "ggml-large-v3-turbo-q5_0.bin",
            "Whisper Large v3 Turbo (compact)",
            "Near-best accuracy at a moderate size; cannot translate",
            574041195,
            "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
            Coverage::Many,
            false,
            false,
        ),
        entry(
            "ggml-large-v3-turbo",
            "ggml-large-v3-turbo.bin",
            "Whisper Large v3 Turbo",
            "Near-best accuracy, full precision; cannot translate",
            1624555275,
            "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
            Coverage::Many,
            false,
            false,
        ),
        entry(
            "ggml-large-v3-q5_0",
            "ggml-large-v3-q5_0.bin",
            "Whisper Large v3 (compact)",
            "Best accuracy and translation, slow without a graphics card",
            1081140203,
            "d75795ecff3f83b5faa89d1900604ad8c780abd5739fae406de19f23ecd98ad1",
            Coverage::Many,
            false,
            true,
        ),
    ]
}

pub fn find(id: &str) -> Option<Model> {
    catalog().into_iter().find(|m| m.id == id)
}

/// The catalog size in megabytes, as the Models list prints it (T3's `formatSize`).
pub fn megabytes(bytes: u64) -> u64 {
    (bytes as f64 / 1024.0 / 1024.0).round() as u64
}

/// T3's `speechModelDownloadPercent`: the final byte count can arrive before the file is written.
pub fn download_percent(downloaded: u64, size: u64) -> u64 {
    (downloaded.saturating_mul(100) / size.max(1)).min(99)
}

/// Why a download did not finish.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DownloadError {
    #[error("The download was cancelled.")]
    Cancelled,
    #[error("Speech model download failed: status {0}.")]
    Status(u16),
    #[error("Speech model download failed: range.")]
    Range,
    #[error("Speech model download failed: size.")]
    Size,
    #[error("Speech model download failed: verification.")]
    Verification,
    #[error("{0}")]
    Io(String),
}

/// What a running download reports; the settings page polls it.
#[derive(Debug, Default)]
pub struct Progress {
    pub downloaded: AtomicU64,
    pub verifying: AtomicBool,
    pub cancelled: AtomicBool,
}

impl Progress {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn downloaded(&self) -> u64 {
        self.downloaded.load(Ordering::Relaxed)
    }

    pub fn verifying(&self) -> bool {
        self.verifying.load(Ordering::Relaxed)
    }
}

const ATTEMPTS: usize = 3;
const LINK_SEARCH_DEPTH: usize = 5;
const LINK_SEARCH_ENTRIES: usize = 5_000;

/// The folder models live in (`<home>/speech/models`), with the downloads that read from it.
#[derive(Clone, Debug)]
pub struct Store {
    dir: PathBuf,
    /// Hugging Face, or a fixture in tests.
    base: String,
    /// Where else a copy may already be (the Hugging Face cache).
    known: Vec<PathBuf>,
}

fn identity(model: &Model, meta: &std::fs::Metadata) -> String {
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis());
    format!("{}:{}:{}", model.sha256, meta.len(), modified)
}

fn digest_of(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The Hugging Face cache's own model folders, where a copy may already be.
pub fn hugging_face_cache_dirs() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = std::env::var_os("HF_HUB_CACHE") {
        roots.push(PathBuf::from(dir));
    }
    if let Some(home) = std::env::var_os("HF_HOME") {
        roots.push(PathBuf::from(home).join("hub"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        roots.push(
            PathBuf::from(home)
                .join(".cache")
                .join("huggingface")
                .join("hub"),
        );
    }
    roots
        .into_iter()
        .map(|root| {
            root.join(format!("models--{}", REPOSITORY.replace('/', "--")))
                .join("snapshots")
        })
        .collect()
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        let store = Self {
            dir,
            base: "https://huggingface.co".into(),
            known: hugging_face_cache_dirs(),
        };
        store.sweep_partials();
        store
    }

    /// A store that fetches from `base` and looks for copies only in `known`.
    pub fn with_source(dir: PathBuf, base: String, known: Vec<PathBuf>) -> Self {
        let store = Self { dir, base, known };
        store.sweep_partials();
        store
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Half-finished downloads from an earlier run are of no use (nothing else is writing yet).
    fn sweep_partials(&self) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with(".part") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    fn own_path(&self, model: &Model) -> PathBuf {
        self.dir.join(&model.filename)
    }

    fn marker(&self, model: &Model) -> PathBuf {
        self.dir.join(format!("{}.verified", model.filename))
    }

    fn source_file(&self, model: &Model) -> PathBuf {
        self.dir.join(format!("{}.source", model.filename))
    }

    /// The file the model is read from: its own, or the one it is linked to.
    pub fn file(&self, model: &Model) -> Option<PathBuf> {
        let own = self.own_path(model);
        if own.is_file() {
            return Some(own);
        }
        let linked = PathBuf::from(
            std::fs::read_to_string(self.source_file(model))
                .ok()?
                .trim(),
        );
        linked.is_file().then_some(linked)
    }

    /// The outside file a linked model is read from.
    pub fn linked_from(&self, model: &Model) -> Option<PathBuf> {
        if self.own_path(model).is_file() {
            return None;
        }
        self.file(model)
    }

    /// A cheap size check for status polls; never hashes the file.
    pub fn is_ready(&self, model: &Model) -> bool {
        self.file(model)
            .and_then(|f| std::fs::metadata(f).ok())
            .is_some_and(|m| m.len() == model.size)
            && !self.is_corrupt(model)
    }

    fn is_corrupt(&self, model: &Model) -> bool {
        let Some(file) = self.file(model) else {
            return false;
        };
        let Ok(meta) = std::fs::metadata(&file) else {
            return false;
        };
        std::fs::read_to_string(self.dir.join(format!("{}.corrupt", model.filename)))
            .is_ok_and(|marked| marked == identity(model, &meta))
    }

    /// The installed file once its SHA-256 has been verified, hashing it on first use.
    pub fn installed_path(&self, model: &Model, progress: Option<&Progress>) -> Option<PathBuf> {
        let file = self.file(model)?;
        let meta = std::fs::metadata(&file).ok()?;
        if meta.len() != model.size {
            return None;
        }
        let marker = identity(model, &meta);
        if std::fs::read_to_string(self.marker(model)).is_ok_and(|recorded| recorded == marker) {
            return Some(file);
        }
        if self.is_corrupt(model) {
            return None;
        }
        if let Some(progress) = progress {
            progress.verifying.store(true, Ordering::Relaxed);
        }
        let valid = digest_of(&file).is_ok_and(|d| d == model.sha256);
        let current = std::fs::metadata(&file).ok()?;
        if !valid {
            let _ = std::fs::write(
                self.dir.join(format!("{}.corrupt", model.filename)),
                identity(model, &current),
            );
            return None;
        }
        if identity(model, &current) != marker {
            return None;
        }
        let _ = std::fs::write(self.marker(model), marker);
        Some(file)
    }

    /// Uses a copy a folder, the Hugging Face cache or the person already has. `source` is a file
    /// or a folder to search; returns the ids it installed. Nothing is copied: the model is read
    /// from where it is.
    pub fn link(&self, models: &[Model], source: &Path) -> std::io::Result<Vec<String>> {
        std::fs::create_dir_all(&self.dir)?;
        let mut linked = Vec::new();
        for (file, size) in files_under(source) {
            for model in models {
                if model.size != size || linked.contains(&model.id) {
                    continue;
                }
                let own = self.own_path(model);
                if std::fs::canonicalize(&file).ok() == std::fs::canonicalize(&own).ok() {
                    continue;
                }
                if self.is_ready(model) && self.installed_path(model, None).is_some() {
                    continue;
                }
                if digest_of(&file).ok().as_deref() != Some(model.sha256.as_str()) {
                    continue;
                }
                let absolute = std::fs::canonicalize(&file)?;
                let _ = std::fs::remove_file(&own);
                std::fs::write(
                    self.source_file(model),
                    absolute.to_string_lossy().as_bytes(),
                )?;
                if let Ok(meta) = std::fs::metadata(&absolute) {
                    let _ = std::fs::write(self.marker(model), identity(model, &meta));
                }
                let _ = std::fs::remove_file(self.dir.join(format!("{}.corrupt", model.filename)));
                linked.push(model.id.clone());
            }
        }
        Ok(linked)
    }

    /// Removes the model; a linked file itself stays where it is.
    pub fn remove(&self, model: &Model) -> std::io::Result<()> {
        for path in [
            self.own_path(model),
            self.marker(model),
            self.source_file(model),
            self.dir.join(format!("{}.corrupt", model.filename)),
        ] {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }

    /// Downloads `model` (or finds a copy), verified. Cancelling removes the partial file.
    pub fn download(&self, model: &Model, progress: &Progress) -> Result<PathBuf, DownloadError> {
        let io = |e: std::io::Error| DownloadError::Io(e.to_string());
        std::fs::create_dir_all(&self.dir).map_err(io)?;
        if let Some(path) = self.installed_path(model, Some(progress)) {
            return Ok(path);
        }
        for snapshot in &self.known {
            for revision in std::fs::read_dir(snapshot).into_iter().flatten().flatten() {
                let copy = revision.path().join(&model.filename);
                if copy.is_file()
                    && self
                        .link(std::slice::from_ref(model), &copy)
                        .is_ok_and(|linked| !linked.is_empty())
                {
                    return self.file(model).ok_or(DownloadError::Verification);
                }
            }
        }
        let partial = self
            .dir
            .join(format!("{}.{}.part", model.filename, unique()));
        let result = self.fetch(model, &partial, progress);
        if result.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        result
    }

    fn fetch(
        &self,
        model: &Model,
        partial: &Path,
        progress: &Progress,
    ) -> Result<PathBuf, DownloadError> {
        let io = |e: std::io::Error| DownloadError::Io(e.to_string());
        let url = model.url(&self.base);
        for attempt in 1..=ATTEMPTS {
            if progress.cancelled.load(Ordering::SeqCst) {
                return Err(DownloadError::Cancelled);
            }
            let offset = std::fs::metadata(partial).map_or(0, |m| m.len());
            if offset == model.size {
                break;
            }
            match fetch_into(model, &url, partial, offset, progress) {
                Ok(downloaded) if downloaded == model.size => break,
                // A bad response does not resume; transport and disk failures do.
                Err(
                    e @ (DownloadError::Status(_)
                    | DownloadError::Range
                    | DownloadError::Size
                    | DownloadError::Cancelled),
                ) => return Err(e),
                Err(_) | Ok(_) if attempt < ATTEMPTS => continue,
                Err(e) => return Err(e),
                Ok(_) => {}
            }
        }
        progress.verifying.store(true, Ordering::Relaxed);
        let complete = std::fs::metadata(partial).is_ok_and(|m| m.len() == model.size);
        if !complete || digest_of(partial).ok().as_deref() != Some(model.sha256.as_str()) {
            return Err(DownloadError::Verification);
        }
        let own = self.own_path(model);
        std::fs::rename(partial, &own).map_err(io)?;
        let _ = std::fs::remove_file(self.source_file(model));
        let _ = std::fs::remove_file(self.dir.join(format!("{}.corrupt", model.filename)));
        if let Ok(meta) = std::fs::metadata(&own) {
            let _ = std::fs::write(self.marker(model), identity(model, &meta));
        }
        Ok(own)
    }
}

fn unique() -> String {
    use std::hash::{BuildHasher, Hasher};
    format!(
        "{:016x}",
        std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish()
    )
}

fn files_under(source: &Path) -> Vec<(PathBuf, u64)> {
    let mut files = Vec::new();
    let mut pending = vec![(source.to_path_buf(), LINK_SEARCH_DEPTH)];
    let mut visited = 0;
    while let Some((entry, depth)) = pending.pop() {
        if visited >= LINK_SEARCH_ENTRIES {
            break;
        }
        visited += 1;
        let Ok(meta) = std::fs::metadata(&entry) else {
            continue;
        };
        if meta.is_file() {
            files.push((entry, meta.len()));
        } else if meta.is_dir() && depth > 0 {
            for child in std::fs::read_dir(&entry).into_iter().flatten().flatten() {
                pending.push((child.path(), depth - 1));
            }
        }
    }
    files
}

fn fetch_into(
    model: &Model,
    url: &str,
    partial: &Path,
    offset: u64,
    progress: &Progress,
) -> Result<u64, DownloadError> {
    let io = |e: std::io::Error| DownloadError::Io(e.to_string());
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(None)
        .timeout_recv_body(Some(std::time::Duration::from_secs(60)))
        .user_agent("ochre")
        .build()
        .new_agent();
    let mut request = agent.get(url);
    if offset > 0 {
        request = request.header("Range", format!("bytes={offset}-"));
    }
    let mut response = request
        .call()
        .map_err(|e| DownloadError::Io(e.to_string()))?;
    let status = response.status().as_u16();
    let resumed = offset > 0 && status == 206;
    if !resumed && status != 200 {
        return Err(DownloadError::Status(status));
    }
    if resumed {
        let range = response
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range);
        if range != Some((offset, model.size - 1, model.size)) {
            return Err(DownloadError::Range);
        }
    }
    let start = if resumed { offset } else { 0 };
    if let Some(length) = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        && length != model.size - start
    {
        return Err(DownloadError::Size);
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(resumed)
        .truncate(!resumed)
        .open(partial)
        .map_err(io)?;
    let mut downloaded = start;
    progress.downloaded.store(downloaded, Ordering::Relaxed);
    let mut reader = response.body_mut().as_reader();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        if progress.cancelled.load(Ordering::SeqCst) {
            return Err(DownloadError::Cancelled);
        }
        let read = reader.read(&mut buffer).map_err(io)?;
        if read == 0 {
            break;
        }
        downloaded += read as u64;
        if downloaded > model.size {
            return Err(DownloadError::Size);
        }
        file.write_all(&buffer[..read]).map_err(io)?;
        progress.downloaded.store(downloaded, Ordering::Relaxed);
    }
    file.flush().map_err(io)?;
    Ok(downloaded)
}

/// `bytes 100-199/200` as `(100, 199, 200)`.
fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (from, to) = range.split_once('-')?;
    Some((from.parse().ok()?, to.parse().ok()?, total.parse().ok()?))
}

#[cfg(test)]
mod tests;

/// What first-run setup offers (T3's `chooseSetupSpeechModel`): the selected model when it can
/// hear the person's language, else the recommended one, else any that can. Without a language
/// hint it offers only the selected model, without a recommendation.
pub fn choose_setup_model(
    selected_id: &str,
    intent: &str,
    preferred: &[String],
) -> Option<(Model, Option<String>, bool)> {
    let all = catalog();
    if intent == "auto" && preferred.is_empty() {
        return all
            .into_iter()
            .find(|m| m.id == selected_id)
            .map(|m| (m, None, false));
    }
    let wanted: Vec<String> = if intent == "auto" {
        preferred.to_vec()
    } else {
        vec![intent.to_owned()]
    };
    for language in wanted {
        let capable: Vec<&Model> = all
            .iter()
            .filter(|m| {
                let effective = crate::language::effective(&m.languages(), intent);
                effective == language || (effective == "auto" && m.languages.contains(&language))
            })
            .collect();
        let pick = capable
            .iter()
            .find(|m| m.id == selected_id)
            .or_else(|| capable.iter().find(|m| m.recommended))
            .or(capable.first());
        if let Some(model) = pick {
            return Some(((*model).clone(), Some(language), model.recommended));
        }
    }
    None
}
