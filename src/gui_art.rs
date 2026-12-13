//! Bounded public video thumbnail cache. No audio download, no arbitrary URLs.
use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions, Ui, vec2};
use std::collections::VecDeque;
use std::io::{Cursor, Read};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

const MAX_CACHE: usize = 128;
const CACHE_BYTES: usize = 4 * 1024 * 1024;
const MAX_PENDING: usize = 3;
const RETRY_AFTER: Duration = Duration::from_secs(30);
const MAX_BYTES: usize = 512 * 1024;
const MAX_DIMENSION: u32 = 1024;
const SMALL: u32 = 96;
const LARGE: u32 = 256;

#[derive(Clone, PartialEq, Eq)]
struct Key {
    id: String,
    edge: u32,
}

type ArtResult = Option<ColorImage>;

struct Cached {
    key: Key,
    texture: Option<TextureHandle>,
    bytes: usize,
    retry_at: Instant,
}

#[derive(Default)]
pub struct ArtworkCache {
    cached: VecDeque<Cached>,
    pending: Vec<(Key, mpsc::Receiver<ArtResult>)>,
    wanted: Vec<Key>,
    bytes: usize,
}

fn valid_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn decode(bytes: Vec<u8>, edge: u32) -> Option<ColorImage> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(8 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader.decode().ok()?.thumbnail(edge, edge).into_rgba8();
    Some(ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}

fn valid_key(key: &str) -> bool {
    valid_id(key) || veloce::providers::catalog::artwork_url(key).is_some()
}

fn fetch(key: &Key) -> Option<ColorImage> {
    let id = &key.id;
    let url = if valid_id(id) {
        format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
    } else {
        veloce::providers::catalog::artwork_url(id)?
    };
    static CLIENT: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(3))
                .timeout(Duration::from_secs(6))
                .build()
                .ok()
        })
        .as_ref()?;
    let response = client.get(url).send().ok()?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|n| n > MAX_BYTES as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    response
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    decode(bytes, key.edge)
}

impl ArtworkCache {
    pub fn begin_frame(&mut self, selected: Option<&str>) {
        self.wanted.clear();
        if let Some(id) = selected {
            self.request(id, LARGE);
        }
    }

    fn request(&mut self, id: &str, edge: u32) {
        if self.wanted.len() < MAX_CACHE
            && valid_key(id)
            && !self
                .wanted
                .iter()
                .any(|key| key.id == id && key.edge >= edge)
        {
            self.wanted.push(Key {
                id: id.to_owned(),
                edge,
            });
        }
    }

    fn insert(&mut self, ctx: &egui::Context, key: Key, image: ArtResult) {
        let bytes = image.as_ref().map_or(0, |i| i.pixels().len() * 4);
        while self.bytes + bytes > CACHE_BYTES || self.cached.len() >= MAX_CACHE {
            let victim = self
                .cached
                .iter()
                .position(|entry| !self.wanted.contains(&entry.key))
                .unwrap_or(0);
            if let Some(old) = self.cached.remove(victim) {
                self.bytes -= old.bytes;
            } else {
                break;
            }
        }
        if bytes > CACHE_BYTES {
            return;
        }
        let texture = image.map(|image| {
            ctx.load_texture(
                format!("cover-{}-{}", key.id, key.edge),
                image,
                TextureOptions::LINEAR,
            )
        });
        self.bytes += bytes;
        self.cached.push_back(Cached {
            key,
            texture,
            bytes,
            retry_at: Instant::now() + RETRY_AFTER,
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let mut i = 0;
        while i < self.pending.len() {
            let result = match self.pending[i].1.try_recv() {
                Ok(image) => Some(image),
                Err(mpsc::TryRecvError::Disconnected) => Some(None),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(image) = result {
                let (key, _) = self.pending.swap_remove(i);
                self.insert(ctx, key, image);
            } else {
                i += 1;
            }
        }
        while self.pending.len() < MAX_PENDING {
            let now = Instant::now();
            let Some(key) = self
                .wanted
                .iter()
                .find(|key| {
                    !self
                        .pending
                        .iter()
                        .any(|(pending, _)| pending.id == key.id && pending.edge >= key.edge)
                        && !self.cached.iter().any(|entry| {
                            entry.key.id == key.id
                                && entry.key.edge >= key.edge
                                && (entry.texture.is_some() || entry.retry_at > now)
                        })
                })
                .cloned()
            else {
                break;
            };
            if let Some(index) = self.cached.iter().position(|entry| entry.key == key)
                && let Some(old) = self.cached.remove(index)
            {
                self.bytes -= old.bytes;
            }
            let (tx, rx) = mpsc::sync_channel(1);
            let worker_key = key.clone();
            self.pending.push((key, rx));
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let result = fetch(&worker_key);
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        }
    }

    pub fn cover(&mut self, ui: &mut Ui, id: Option<&str>, size: f32) {
        let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let edge = if size > 96.0 { LARGE } else { SMALL };
        let index = id.and_then(|id| {
            self.cached.iter().rposition(|entry| {
                entry.key.id == id && entry.key.edge >= edge && entry.texture.is_some()
            })
        });
        if index.is_none()
            && let Some(id) = id
        {
            self.request(id, edge);
        }
        // Touch only actual drawn covers, giving off-screen entries lower priority.
        if let Some(index) = index
            && let Some(entry) = self.cached.remove(index)
        {
            self.cached.push_back(entry);
        }
        let painter = ui.painter();
        if let Some(texture) = index
            .and_then(|_| self.cached.back())
            .and_then(|entry| entry.texture.as_ref())
        {
            let dimensions = texture.resolution_vec2();
            let aspect = dimensions.x / dimensions.y;
            let uv = if aspect > 1.0 {
                egui::Rect::from_center_size(egui::pos2(0.5, 0.5), vec2(1.0 / aspect, 1.0))
            } else {
                egui::Rect::from_center_size(egui::pos2(0.5, 0.5), vec2(1.0, aspect))
            };
            painter.image(texture.id(), rect, uv, Color32::WHITE);
        } else {
            // Deliberate vector placeholder, not fabricated cover art.
            painter.rect_filled(rect, 9, Color32::from_rgb(55, 43, 82));
            let center = rect.center();
            let radius = size * 0.31;
            painter.circle_filled(center, radius, Color32::from_rgb(38, 31, 56));
            painter.circle_stroke(center, radius * 0.72, (1.0, Color32::from_rgb(95, 76, 140)));
            painter.circle_stroke(center, radius * 0.43, (1.0, Color32::from_rgb(95, 76, 140)));
            painter.circle_filled(center, radius * 0.19, Color32::from_rgb(192, 174, 255));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_requests_are_bounded_deduplicated_and_reset() {
        let mut cache = ArtworkCache::default();
        cache.begin_frame(Some("AAAAAAAAAAA"));
        cache.request("AAAAAAAAAAA", LARGE);
        for i in 0..150 {
            cache.request(&format!("{i:011}"), SMALL);
        }
        assert_eq!(cache.wanted.len(), MAX_CACHE);
        assert_eq!(cache.wanted[0].id, "AAAAAAAAAAA");
        cache.begin_frame(Some("BBBBBBBBBBB"));
        cache.request("CCCCCCCCCCC", SMALL);
        assert_eq!(cache.wanted.len(), 2);
        assert_eq!(cache.wanted[0].id, "BBBBBBBBBBB");
        assert_eq!(cache.wanted[1].id, "CCCCCCCCCCC");
    }

    #[test]
    fn rejects_untrusted_ids_and_oversized_images() {
        assert!(valid_id("wuRe9VnV1js"));
        assert!(!valid_id("../private"));
        assert!(decode(vec![0; MAX_BYTES + 1], LARGE).is_none());
        assert!(decode(vec![0; 32], LARGE).is_none());
    }

    #[test]
    fn texture_cache_respects_byte_budget() {
        let ctx = egui::Context::default();
        let mut cache = ArtworkCache::default();
        for i in 0..24 {
            cache.insert(
                &ctx,
                Key {
                    id: format!("{i:011}"),
                    edge: LARGE,
                },
                Some(ColorImage::filled([256, 256], Color32::BLACK)),
            );
            assert!(cache.bytes <= CACHE_BYTES);
        }
        assert_eq!(cache.cached.len(), 16);
        assert_eq!(cache.cached.front().unwrap().key.id, "00000000008");
    }

    #[test]
    fn jpeg_thumbnail_is_bounded() {
        let mut bytes = Vec::new();
        let pixels = vec![160; 480 * 360 * 3];
        image::codecs::jpeg::JpegEncoder::new(&mut bytes)
            .encode(&pixels, 480, 360, image::ExtendedColorType::Rgb8)
            .unwrap();
        let image = decode(bytes, LARGE).unwrap();
        assert_eq!(image.resolution(), [256, 192]);
    }
}
