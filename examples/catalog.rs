//! Opt-in feasibility probe. Never print media URLs or persist audio.
use rustypipe::{client::RustyPipe, model::AudioCodec};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let query = std::env::args().nth(1).ok_or("expected a song title")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async { tokio::time::timeout(Duration::from_secs(35), probe(&query)).await? })
}

async fn probe(query: &str) -> Result<(), Box<dyn std::error::Error>> {
    let client = RustyPipe::new();
    let results = client
        .query()
        .music_search_tracks(query)
        .await
        .map_err(|_| "catalog search failed")?;
    let song = results
        .items
        .items
        .iter()
        .find(|track| track.track_type.is_track())
        .ok_or("no official song")?;
    println!("Official song found: {}", song.name);
    let player = client
        .query()
        .player(&song.id)
        .await
        .map_err(|_| "stream resolution failed")?;
    let aac = player
        .audio_streams
        .iter()
        .find(|stream| stream.codec == AudioCodec::Mp4a)
        .ok_or("no AAC representation")?;
    println!("Resolved AAC at {} bits/s", aac.bitrate);
    let mut response = reqwest::Client::new()
        .get(&aac.url)
        .header("Range", "bytes=0-65535")
        .send()
        .await
        .map_err(|_| "media request failed")?;
    if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return Err(format!("media range returned {}", response.status()).into());
    }
    let mut prefix = Vec::with_capacity(65536);
    while let Some(chunk) = response.chunk().await.map_err(|_| "media read failed")? {
        if prefix.len() + chunk.len() > 65536 {
            return Err("oversized range".into());
        }
        prefix.extend_from_slice(&chunk);
    }
    if prefix.get(4..8) != Some(b"ftyp") {
        return Err("expected MP4 header".into());
    }
    println!("Verified {} bytes of MP4 via HTTP 206", prefix.len());
    Ok(())
}
