//! Bounded public video thumbnail cache. No audio download, no arbitrary URLs.
use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions, Ui, vec2};
use std::collections::VecDeque;
use std::io::{Cursor, Read};
use std::sync::mpsc;
use std::time::Duration;

const MAX_CACHE: usize = 32;
const MAX_BYTES: usize = 512 * 1024;
const MAX_DIMENSION: u32 = 1024;
const TEXTURE_EDGE: u32 = 256;

type ArtResult = (String, Option<ColorImage>);

#[derive(Default)]
pub struct ArtworkCache {
    cached: VecDeque<(String, Option<TextureHandle>)>,
    pending: Option<mpsc::Receiver<ArtResult>>,
    wanted: Vec<String>,
}

fn valid_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn decode(bytes: Vec<u8>) -> Option<ColorImage> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(8 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader
        .decode()
        .ok()?
        .thumbnail(TEXTURE_EDGE, TEXTURE_EDGE)
        .into_rgba8();
    Some(ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}

fn valid_key(key: &str) -> bool {
    valid_id(key) || veloce::providers::catalog::artwork_url(key).is_some()
}

fn fetch(id: &str) -> Option<ColorImage> {
    let url = if valid_id(id) {
        format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
    } else {
        veloce::providers::catalog::artwork_url(id)?
    };
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(6))
        .build()
        .ok()?;
    let response = client
        .get(url)
        .send()
        .ok()?;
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
    decode(bytes)
}

impl ArtworkCache {
    pub fn begin_frame(&mut self, selected: Option<&str>) {
        self.wanted.clear();
        if let Some(id) = selected {
            self.request(id);
        }
    }

    fn request(&mut self, id: &str) {
        if self.wanted.len() < MAX_CACHE && valid_key(id) && !self.wanted.iter().any(|key| key == id)
        {
            self.wanted.push(id.to_owned());
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok((id, image)) => {
                    let texture = image.map(|image| {
                        ctx.load_texture(format!("cover-{id}"), image, TextureOptions::LINEAR)
                    });
                    if self.cached.len() >= MAX_CACHE {
                        // Prefer evicting an image that is not currently visible.
                        let victim = self
                            .cached
                            .iter()
                            .position(|(id, _)| !self.wanted.contains(id))
                            .unwrap_or(0);
                        self.cached.remove(victim);
                    }
                    self.cached.push_back((id, texture));
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.pending = None,
                Err(mpsc::TryRecvError::Empty) => return,
            }
        }
        if let Some(id) = self
            .wanted
            .iter()
            .find(|id| valid_key(id) && !self.cached.iter().any(|(key, _)| key == *id))
        {
            let id = id.clone();
            let (tx, rx) = mpsc::sync_channel(1);
            self.pending = Some(rx);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let result = fetch(&id);
                let _ = tx.send((id, result));
                ctx.request_repaint();
            });
        }
    }

    pub fn cover(&mut self, ui: &mut Ui, id: Option<&str>, size: f32) {
        let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }
        if let Some(id) = id {
            self.request(id);
        }
        let painter = ui.painter();
        if let Some(texture) = id
            .and_then(|id| self.cached.iter().find(|(key, _)| key == id))
            .and_then(|(_, image)| image.as_ref())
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
        cache.request("AAAAAAAAAAA");
        for i in 0..40 {
            cache.request(&format!("{i:011}"));
        }
        assert_eq!(cache.wanted.len(), MAX_CACHE);
        assert_eq!(cache.wanted[0], "AAAAAAAAAAA");
        cache.begin_frame(Some("BBBBBBBBBBB"));
        cache.request("CCCCCCCCCCC");
        assert_eq!(cache.wanted, ["BBBBBBBBBBB", "CCCCCCCCCCC"]);
    }

    #[test]
    fn rejects_untrusted_ids_and_oversized_images() {
        assert!(valid_id("wuRe9VnV1js"));
        assert!(!valid_id("../private"));
        assert!(decode(vec![0; MAX_BYTES + 1]).is_none());
        assert!(decode(vec![0; 32]).is_none());
    }

    #[test]
    fn jpeg_thumbnail_is_bounded() {
        let mut bytes = Vec::new();
        let pixels = vec![160; 480 * 360 * 3];
        image::codecs::jpeg::JpegEncoder::new(&mut bytes)
            .encode(&pixels, 480, 360, image::ExtendedColorType::Rgb8)
            .unwrap();
        let image = decode(bytes).unwrap();
        assert_eq!(image.resolution(), [256, 192]);
    }
}
