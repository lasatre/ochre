//! The pictures replies and tool calls show, decoded away from the UI thread and bounded in
//! memory. A picture is asked for once, when a row that shows it is built (rows are built near
//! the viewport only). One that left memory keeps its size, so nothing moves while it comes back;
//! one whose file the agent may have changed stays up until the new one has decoded.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use ochre_client::Client;
use ochre_wire::workspace::AssetRef;
use rune::Waker;
use rune::image::{Image, ImageCache, ImageLimits};

/// The longest side a reply's picture has (T3's 30rem).
pub(crate) const MAX_SIDE: f32 = 480.0;
/// Decoded pixels kept, past the pictures on screen.
const BUDGET: usize = 64 * 1024 * 1024;
/// The pictures asked for last are never let go: they are the ones on screen.
const ON_SCREEN: u64 = 24;
/// Sizes and failures remembered; past it the oldest that hold no picture are forgotten.
const REMEMBERED: usize = 2000;
/// An animation whose frames take more than this decodes as it plays.
const ANIMATION_BYTES: u64 = 8 * 1024 * 1024;

/// What a picture looks like now.
#[derive(Clone, Debug)]
pub(crate) enum Shown {
    /// On its way; its size when it was seen before.
    Loading(Option<[f32; 2]>),
    Ready(Image, [f32; 2]),
    Failed,
}

#[derive(Default)]
struct Entry {
    /// The last picture that decoded.
    image: Option<Image>,
    /// The picture that takes its place once it has decoded.
    next: Option<Image>,
    /// The file's own size in pixels, turned as it is shown.
    size: Option<[f32; 2]>,
    next_size: Option<[f32; 2]>,
    failed: bool,
    asked: bool,
    revision: u64,
    used: u64,
}

impl Entry {
    /// Takes over what finished decoding.
    fn settle(&mut self) {
        let Some(next) = self.next.take_if(|next| next.is_ready()) else {
            return;
        };
        self.asked = false;
        if next.error().is_some() {
            self.failed = true;
            self.image = None;
            return;
        }
        self.failed = false;
        self.size = self.next_size.take().or_else(|| next.intrinsic_size());
        self.image = Some(next);
    }

    fn bytes(&self) -> usize {
        self.image.as_ref().map_or(0, Image::decoded_bytes)
    }
}

#[derive(Default)]
struct Inner {
    entries: HashMap<AssetRef, Entry>,
    images: Option<Arc<ImageCache>>,
    tick: u64,
}

#[derive(Clone, Default)]
pub(crate) struct MediaCache(Arc<Mutex<Inner>>);

impl MediaCache {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The picture `asset` names. `revision` changes when the agent may have written the file
    /// again; a picture that failed is tried again then, never on its own.
    pub(crate) fn get(
        &self,
        client: &Client,
        wake: &Waker,
        asset: &AssetRef,
        revision: u64,
    ) -> Shown {
        let mut inner = self.inner();
        inner.tick += 1;
        let tick = inner.tick;
        let images = inner
            .images
            .get_or_insert_with(|| Arc::new(ImageCache::new(wake.clone())))
            .clone();
        if !inner.entries.contains_key(asset) {
            inner.entries.insert(asset.clone(), Entry::default());
        }
        let Some(entry) = inner.entries.get_mut(asset) else {
            return Shown::Failed;
        };
        entry.used = tick;
        entry.settle();
        let stale = entry.revision != revision;
        let wanted = if entry.asked {
            false
        } else {
            stale || (entry.image.is_none() && !entry.failed)
        };
        if wanted {
            entry.asked = true;
            entry.revision = revision;
            let (cache, client, wake) = (self.clone(), client.clone(), wake.clone());
            let asset = asset.clone();
            client.clone().spawn(async move {
                let read = read(&client, &asset).await;
                cache.arrived(&images, &asset, read.map(|(_, bytes)| bytes));
                wake();
            });
        }
        let shown = match (&entry.image, entry.size) {
            (Some(image), Some(size)) => Shown::Ready(image.clone(), size),
            _ if entry.failed && !entry.asked => Shown::Failed,
            _ => Shown::Loading(entry.size),
        };
        inner.trim();
        shown
    }

    /// The bytes came, or did not: starts decoding, off the UI thread.
    fn arrived(&self, images: &ImageCache, asset: &AssetRef, bytes: Option<Vec<u8>>) {
        let decoded = bytes.map(|bytes| {
            let size = natural_size(&bytes);
            let limits = ImageLimits::new().with_stream_animations_over(ANIMATION_BYTES);
            let image = images.load_scaled_with_limits(bytes, MAX_SIDE, 2.0, limits);
            (image, size)
        });
        let mut inner = self.inner();
        let Some(entry) = inner.entries.get_mut(asset) else {
            return;
        };
        match decoded {
            Some((image, size)) => {
                entry.next = Some(image);
                entry.next_size = size;
                entry.settle();
            }
            None => {
                entry.asked = false;
                entry.failed = true;
                entry.image = None;
            }
        }
    }

    #[cfg(test)]
    fn held(&self) -> usize {
        self.inner()
            .entries
            .values()
            .filter(|e| e.image.is_some())
            .count()
    }
}

impl Inner {
    fn trim(&mut self) {
        let mut total: usize = self.entries.values().map(Entry::bytes).sum();
        if total <= BUDGET && self.entries.len() <= REMEMBERED {
            return;
        }
        let newest = self.tick;
        let mut old: Vec<(u64, AssetRef)> = self
            .entries
            .iter()
            .filter(|(_, e)| !e.asked && e.used + ON_SCREEN <= newest)
            .map(|(asset, e)| (e.used, asset.clone()))
            .collect();
        old.sort_by_key(|(used, _)| *used);
        for (_, asset) in &old {
            if total <= BUDGET {
                break;
            }
            if let Some(entry) = self.entries.get_mut(asset) {
                total -= entry.bytes();
                entry.image = None;
            }
        }
        for (_, asset) in &old {
            if self.entries.len() <= REMEMBERED {
                break;
            }
            if self.entries.get(asset).is_some_and(|e| e.image.is_none()) {
                self.entries.remove(asset);
            }
        }
    }
}

/// A file's bytes and name, from the host; a `data:` address is decoded here.
pub(crate) async fn read(client: &Client, asset: &AssetRef) -> Option<(String, Vec<u8>)> {
    use base64::Engine as _;
    if let AssetRef::Remote { url, .. } = asset
        && url
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
    {
        return ochre_wire::media::data_url(url);
    }
    let got = client
        .call::<ochre_wire::method::AssetGet>(asset.clone())
        .await
        .ok()?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(got.data)
        .ok()?;
    Some((got.name, bytes))
}

/// The longest side of a picture that is decoded, and the most memory one takes.
const PICTURE_SIDE_MAX: u32 = 16_384;
const PICTURE_BYTES_MAX: u64 = 256 * 1024 * 1024;

/// Decodes a picture a host sent. A small file can claim a huge picture, so its size is bounded.
pub(crate) fn load_picture(bytes: &[u8]) -> image::ImageResult<image::DynamicImage> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(PICTURE_SIDE_MAX);
    limits.max_image_height = Some(PICTURE_SIDE_MAX);
    limits.max_alloc = Some(PICTURE_BYTES_MAX);
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(limits);
    reader.decode()
}

/// A raster picture's size as its header has it, turned as its EXIF data says; none for an SVG,
/// which the decoder measures.
fn natural_size(bytes: &[u8]) -> Option<[f32; 2]> {
    use image::ImageDecoder as _;
    use image::metadata::Orientation;
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (w, h) = decoder.dimensions();
    let turned = matches!(
        decoder.orientation().unwrap_or(Orientation::NoTransforms),
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    Some(if turned {
        [h as f32, w as f32]
    } else {
        [w as f32, h as f32]
    })
}

/// A short number for what a revision is told by.
pub(crate) fn revision_of(id: Option<&str>) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::hash::DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn asset(n: usize) -> AssetRef {
        AssetRef::Media {
            path: format!("C:/{n}.png"),
        }
    }

    #[test]
    fn a_picture_larger_than_any_real_one_is_not_decoded() {
        assert!(load_picture(&png(40, 30)).is_ok());
        assert!(load_picture(&png(PICTURE_SIDE_MAX + 1, 1)).is_err());
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(w, h, image::Rgba([w as u8, h as u8, 9, 255]))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    /// Puts a decoded picture in the cache as an answer of the host would.
    fn arrive(cache: &MediaCache, asset: &AssetRef, bytes: Option<Vec<u8>>) {
        let images = {
            let mut inner = cache.inner();
            inner.tick += 1;
            let tick = inner.tick;
            let entry = inner.entries.entry(asset.clone()).or_default();
            entry.used = tick;
            entry.asked = true;
            inner
                .images
                .get_or_insert_with(|| Arc::new(ImageCache::new(Arc::new(|| {}))))
                .clone()
        };
        cache.arrived(&images, asset, bytes);
        let mut inner = cache.inner();
        if let Some(entry) = inner.entries.get_mut(asset) {
            if let Some(next) = &entry.next {
                let _ = next.wait();
            }
            entry.settle();
        }
        inner.trim();
    }

    #[test]
    fn a_picture_keeps_its_own_size_and_a_new_one_replaces_it_only_when_decoded() {
        let cache = MediaCache::default();
        arrive(&cache, &asset(1), Some(png(1200, 600)));
        {
            let inner = cache.inner();
            let entry = &inner.entries[&asset(1)];
            assert_eq!(entry.size, Some([1200.0, 600.0]));
            assert_eq!(entry.image.as_ref().unwrap().size(), Some([960, 480]));
            assert!(!entry.asked && !entry.failed);
        }
        arrive(&cache, &asset(1), Some(png(300, 300)));
        assert_eq!(cache.inner().entries[&asset(1)].size, Some([300.0, 300.0]));
        arrive(&cache, &asset(1), Some(b"no picture".to_vec()));
        assert!(cache.inner().entries[&asset(1)].failed);
        arrive(&cache, &asset(2), None);
        assert!(cache.inner().entries[&asset(2)].failed);
    }

    #[test]
    fn a_long_thread_keeps_the_newest_pictures_and_every_size() {
        let cache = MediaCache::default();
        for n in 0..60 {
            arrive(&cache, &asset(n), Some(png(960, 900 + n as u32)));
        }
        let held = cache.held();
        assert!((ON_SCREEN as usize..30).contains(&held), "{held}");
        let inner = cache.inner();
        assert!(inner.entries[&asset(59)].image.is_some());
        assert!(inner.entries[&asset(0)].image.is_none());
        assert_eq!(inner.entries[&asset(0)].size, Some([960.0, 900.0]));
    }

    #[test]
    fn a_turned_photo_is_measured_as_it_is_shown() {
        assert_eq!(natural_size(&png(20, 10)), Some([20.0, 10.0]));
        assert_eq!(natural_size(b"<svg/>"), None);
    }
}
