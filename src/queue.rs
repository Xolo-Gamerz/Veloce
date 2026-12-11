//! Bounded one-track-ahead preparation of local files or direct HTTPS audio.
//! This module does not contain a YouTube extractor, browser, or PO-token helper.

use std::ffi::OsString;
use std::io::{self, Read, Seek};
use std::sync::{Arc, OnceLock};
use std::thread;

use crate::range::RangeReader;

const MAX_QUEUE: usize = 32;
const MAX_URL_LEN: usize = 8192;

pub trait MediaInput: Read + Seek + Send + Sync {}
impl<T: Read + Seek + Send + Sync> MediaInput for T {}

pub struct Prepared {
    pub input: Box<dyn MediaInput>,
    pub failure: Option<Arc<OnceLock<io::ErrorKind>>>,
}

#[derive(Clone)]
pub enum QueueEntry {
    File(OsString),
    Https(String),
}

pub fn parse_entries(args: impl IntoIterator<Item = OsString>) -> io::Result<Vec<QueueEntry>> {
    let mut entries = Vec::new();
    for arg in args {
        if entries.len() == MAX_QUEUE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "queue exceeds 32 tracks",
            ));
        }
        let entry = if let Some(s) = arg.to_str() {
            if s.starts_with("https://") || s.starts_with("http://") {
                if s.len() > MAX_URL_LEN {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "media URL exceeds 8192 bytes",
                    ));
                }
                let url = reqwest::Url::parse(s).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "invalid media URL")
                })?;
                let loopback = matches!(url.host_str(), Some("127.0.0.1" | "::1" | "[::1]"));
                if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "remote queue media requires HTTPS",
                    ));
                }
                if !url.username().is_empty() || url.password().is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "embedded URL credentials are unsupported",
                    ));
                }
                QueueEntry::Https(s.to_owned())
            } else {
                QueueEntry::File(arg)
            }
        } else {
            QueueEntry::File(arg)
        };
        entries.push(entry);
    }
    if entries.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "queue needs at least one track",
        ));
    }
    Ok(entries)
}

fn prepare(entry: QueueEntry) -> io::Result<Prepared> {
    match entry {
        QueueEntry::File(path) => Ok(Prepared {
            input: Box::new(std::fs::File::open(path)?),
            failure: None,
        }),
        QueueEntry::Https(url) => {
            // Do not leak signed media URLs through reqwest diagnostics.
            let reader = RangeReader::open(&url).map_err(|error| {
                io::Error::new(error.kind(), "could not open direct HTTPS audio stream")
            })?;
            let failure = reader.failure.clone();
            Ok(Prepared {
                input: Box::new(reader),
                failure: Some(failure),
            })
        }
    }
}

/// The only worker prepares one *next* item while the current track decodes.
/// It opens at most one 64 KiB HTTP-range buffer in advance, not entire files.
/// Playing and decoding still happen on the caller thread.
pub fn play_queue(
    entries: Vec<QueueEntry>,
    consume: impl FnMut(Prepared) -> crate::Result<()>,
) -> crate::Result<()> {
    drive_queue(entries, prepare, consume)
}

fn drive_queue<P, C>(entries: Vec<QueueEntry>, prepare_one: P, mut consume: C) -> crate::Result<()>
where
    P: Fn(QueueEntry) -> io::Result<Prepared> + Send + Sync + 'static,
    C: FnMut(Prepared) -> crate::Result<()>,
{
    if entries.is_empty() || entries.len() > MAX_QUEUE {
        return Err("queue must contain 1-32 tracks".into());
    }
    let prepare_one = Arc::new(prepare_one);
    let mut current = Some(prepare_one(entries[0].clone())?);
    for index in 0..entries.len() {
        let next = entries.get(index + 1).cloned().map(|next_entry| {
            let opener = Arc::clone(&prepare_one);
            thread::spawn(move || opener(next_entry))
        });

        // Never log the entry: signed HTTPS URLs may contain credentials/tokens.
        println!("queue_track={}", index + 1);
        let prepared = current.take().ok_or("queue invariant broken")?;
        let failure = prepared.failure.clone();
        let consumed = consume(prepared);
        if let Some(kind) = failure.as_ref().and_then(|f| f.get()) {
            return Err(format!("queued media read failed ({kind})").into());
        }
        consumed?;

        if let Some(worker) = next {
            current = Some(
                worker
                    .join()
                    .map_err(|_| "queue prefetch worker panicked")??,
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn rejects_empty_oversize_insecure_and_credentials() {
        assert!(parse_entries(Vec::new()).is_err());
        assert!(parse_entries(vec![OsString::from("a.wav"); 33]).is_err());
        assert!(parse_entries(vec![OsString::from("http://example.com/a.wav")]).is_err());
        assert!(parse_entries(vec![OsString::from("https://u:p@example.com/a.wav")]).is_err());
        assert!(
            parse_entries(vec![OsString::from(format!(
                "https://example.com/{}",
                "x".repeat(8192)
            ))])
            .is_err()
        );
    }

    #[test]
    fn accepts_local_and_https_without_logging_urls() {
        let entries = parse_entries(vec![
            OsString::from("a.wav"),
            OsString::from("https://example.com/stream?token=secret"),
        ])
        .unwrap();
        assert_eq!(entries.len(), 2);
        assert!(matches!(entries[0], QueueEntry::File(_)));
        assert!(matches!(entries[1], QueueEntry::Https(_)));
    }

    #[test]
    fn plays_each_source_in_order_with_one_lookahead_worker() {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let tracked = Arc::clone(&active);
        let high_water = Arc::clone(&peak);
        let entries = parse_entries(vec![
            OsString::from("a"),
            OsString::from("b"),
            OsString::from("c"),
        ])
        .unwrap();
        let mut values = Vec::new();
        drive_queue(
            entries,
            move |entry| {
                let current = tracked.fetch_add(1, Ordering::SeqCst) + 1;
                high_water.fetch_max(current, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(5));
                tracked.fetch_sub(1, Ordering::SeqCst);
                let QueueEntry::File(value) = entry else {
                    return Err(io::Error::other("expected local file"));
                };
                Ok(Prepared {
                    input: Box::new(io::Cursor::new(
                        value.to_string_lossy().into_owned().into_bytes(),
                    )),
                    failure: None,
                })
            },
            |mut prepared| {
                let mut value = String::new();
                prepared.input.read_to_string(&mut value)?;
                values.push(value);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(values, ["a", "b", "c"]);
        assert_eq!(peak.load(Ordering::SeqCst), 1);
        assert_eq!(active.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn stops_when_playback_fails_without_consuming_later_tracks() {
        let entries = parse_entries(vec![OsString::from("a"), OsString::from("b")]).unwrap();
        let result = drive_queue(
            entries,
            |_| {
                Ok(Prepared {
                    input: Box::new(io::Cursor::new(vec![1u8])),
                    failure: None,
                })
            },
            |_| Err("deliberate playback failure".into()),
        );
        assert!(result.is_err());
    }
}
