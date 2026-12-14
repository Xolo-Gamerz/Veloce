// UI-thread Image handles; worker threads return only bounded RGBA bytes.
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::collections::VecDeque;
use std::io::{Cursor, Read};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

const BUDGET: usize = 4 * 1024 * 1024;
const MAX_RESPONSE: usize = 512 * 1024;
type Key = (String, u32);

struct Cached {
    key: Key,
    image: Option<Image>,
    retry_at: Instant,
}

#[derive(Default)]
pub(super) struct Art {
    cached: VecDeque<Cached>,
    wanted: VecDeque<Key>,
    pending: Vec<(Key, mpsc::Receiver<Option<Vec<u8>>>)>,
    bytes: usize,
}

pub(super) fn valid_cover_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn import_cover(path: &std::path::Path, dir: &std::path::Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    let mut data = Vec::new();
    std::fs::File::open(path).ok()?.take(4*1024*1024+1).read_to_end(&mut data).ok()?;
    if data.len() > 4*1024*1024 { return None; }
    let mut reader = image::ImageReader::with_format(Cursor::new(data), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64*1024*1024);
    reader.limits(limits);
    let im = reader.decode().ok()?;
    let edge = im.width().min(im.height());
    if edge == 0 { return None; }
    let rgb = im.crop_imm((im.width()-edge)/2,(im.height()-edge)/2,edge,edge)
        .resize_exact(256,256,image::imageops::FilterType::Triangle).into_rgb8();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg,85)
        .encode(&rgb,256,256,image::ExtendedColorType::Rgb8).ok()?;
    let key = format!("{:x}",Sha256::digest(&jpeg));
    std::fs::create_dir_all(dir).ok()?;
    std::fs::write(dir.join(format!("{key}.jpg")),jpeg).ok()?;
    Some(key)
}

fn fetch(key: &Key) -> Option<Vec<u8>> {
    if let Some(id) = key.0.strip_prefix("mix:") {
        if !valid_cover_key(id) { return None; }
        let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Veloce").join("covers").join(format!("{id}.jpg"));
        let mut data = Vec::new();
        std::fs::File::open(path).ok()?.take((MAX_RESPONSE+1) as u64).read_to_end(&mut data).ok()?;
        return decode(data,key.1);
    }
    let url = if veloce::providers::catalog::valid_id(&key.0) {
        format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", key.0)
    } else {
        veloce::providers::catalog::artwork_url(&key.0)?
    };
    static CLIENT: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 3 || veloce::providers::catalog::artwork_url(attempt.url().as_str()).is_none() { attempt.stop() } else { attempt.follow() }
            }))
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(6))
            .build()
            .ok()
    }).as_ref()?;
    let response = client.get(url).header(reqwest::header::ACCEPT,"image/jpeg,image/png,image/webp").send().ok()?;
    if !response.status().is_success()
        || response.content_length().is_some_and(|n| n > MAX_RESPONSE as u64)
    {
        return None;
    }
    let mut data = Vec::new();
    response.take((MAX_RESPONSE + 1) as u64).read_to_end(&mut data).ok()?;
    decode(data, key.1)
}

fn decode(data: Vec<u8>, edge: u32) -> Option<Vec<u8>> {
    if data.len() > MAX_RESPONSE {
        return None;
    }
    let mut reader = image::ImageReader::new(Cursor::new(data)).with_guessed_format().ok()?;
    if !matches!(reader.format(),Some(image::ImageFormat::Jpeg | image::ImageFormat::Png | image::ImageFormat::WebP)) { return None; }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(8 * 1024 * 1024);
    reader.limits(limits);
    let source = reader.decode().ok()?;
    let size = source.width().min(source.height());
    if size == 0 {
        return None;
    }
    let mut pixels = source.crop_imm((source.width() - size) / 2, (source.height() - size) / 2, size, size)
        .resize_exact(edge, edge, image::imageops::FilterType::Triangle)
        .into_rgba8();
    // Keep the same rounded artwork even with the software renderer.
    let radius = (edge as f32 * 0.085).max(2.0);
    for (x, y, pixel) in pixels.enumerate_pixels_mut() {
        let x = x as f32 + 0.5;
        let y = y as f32 + 0.5;
        let dx = (radius - x).max(x - (edge as f32 - radius)).max(0.0);
        let dy = (radius - y).max(y - (edge as f32 - radius)).max(0.0);
        let alpha = (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
        pixel.0[3] = (255.0 * alpha) as u8;
    }
    Some(pixels.into_raw())
}

impl Art {
    pub(super) fn begin(&mut self) {
        self.wanted.clear();
    }

    pub(super) fn get(&mut self, key: Option<String>, edge: u32) -> Option<Image> {
        let key = (key?, edge);
        if let Some(index) = self.cached.iter().rposition(|c| c.key.0 == key.0 && c.key.1 >= key.1 && c.image.is_some()) {
            let found = self.cached.remove(index)?;
            let image = found.image.clone();
            self.cached.push_back(found);
            return image;
        }
        if !self.cached.iter().any(|c| c.key == key && c.retry_at > Instant::now())
            && !self.pending.iter().any(|(k, _)| *k == key)
            && !self.wanted.contains(&key)
            && self.wanted.len() < 96
        {
            self.wanted.push_back(key.clone());
        }
        self.cached.iter().rev().find(|c| c.key.0 == key.0 && c.image.is_some()).and_then(|c| c.image.clone())
    }

    pub(super) fn poll(&mut self) -> bool {
        let mut changed = false;
        let mut i = 0;
        while i < self.pending.len() {
            let result = match self.pending[i].1.try_recv() {
                Ok(data) => Some(data),
                Err(mpsc::TryRecvError::Disconnected) => Some(None),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(data) = result {
                let (key, _) = self.pending.swap_remove(i);
                let edge = key.1;
                let bytes = data.as_ref().map_or(0, Vec::len);
                while self.bytes + bytes > BUDGET || self.cached.len() >= 128 {
                    let Some(old) = self.cached.pop_front() else { break };
                    if old.image.is_some() {
                        self.bytes -= (old.key.1 * old.key.1 * 4) as usize;
                    }
                }
                let image = data.map(|data| Image::from_rgba8(
                    SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&data, edge, edge)
                ));
                self.bytes += bytes;
                self.cached.push_back(Cached { key, image, retry_at: Instant::now() + Duration::from_secs(30) });
                changed = true;
            } else {
                i += 1;
            }
        }
        while self.pending.len() < 3 {
            let Some(key) = self.wanted.pop_front() else { break };
            if let Some(index) = self.cached.iter().position(|c| c.key == key) {
                if self.cached[index].image.is_some() || self.cached[index].retry_at > Instant::now() {
                    continue;
                }
                self.cached.remove(index);
            }
            let (tx, rx) = mpsc::sync_channel(1);
            let worker_key = key.clone();
            self.pending.push((key, rx));
            std::thread::spawn(move || { let _ = tx.send(fetch(&worker_key)); });
        }
        changed
    }
}

pub(super) fn format_smoke() -> crate::Result<()> {
    use image::ImageEncoder;
    let pixels = vec![120; 128*128*3];
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png).write_image(&pixels,128,128,image::ExtendedColorType::Rgb8)?;
    let mut webp = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut webp).write_image(&pixels,128,128,image::ExtendedColorType::Rgb8)?;
    for bytes in [png,webp] {
        let rgba = decode(bytes,96).ok_or("album cover decode failed")?;
        assert_eq!(rgba.len(),96*96*4);
        assert_eq!(rgba[(48*96+48)*4+3],255);
    }
    assert!(decode(b"not an image".to_vec(),96).is_none());
    println!("sidecar_album_png_webp_decode=PASS");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decode_bounds_and_rounds() {
        let mut jpeg = Vec::new();
        let pixels = vec![120; 480 * 360 * 3];
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(&pixels, 480, 360, image::ExtendedColorType::Rgb8).unwrap();
        let rgba = decode(jpeg, 96).unwrap();
        assert_eq!(rgba.len(), 96 * 96 * 4);
        assert_eq!(rgba[3], 0);
        assert_eq!(rgba[(48 * 96 + 48) * 4 + 3], 255);
        assert!(decode(vec![0; MAX_RESPONSE + 1], 96).is_none());
    }
}
