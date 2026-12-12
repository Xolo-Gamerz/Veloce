use super::{MAX_TRACKS, ProviderError, Result, Track};
use serde_json::Value;

pub(super) fn valid_id(value: &str) -> bool {
    value.len() == 11
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn bounded_text(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(160)
        .filter(|c| !c.is_control())
        .collect()
}

pub(super) fn parse_search(value: &Value) -> Result<Vec<Track>> {
    if !value.get("contents").is_some_and(Value::is_object) {
        return Err(ProviderError::InvalidResponse);
    }
    let mut tracks = Vec::new();
    visit(&value["contents"], &mut tracks, 0);
    Ok(tracks)
}

// Only traverse the bounded JSON payload; retain at most 20 compact records.
// Recursive descent stops at depth 48, independent of provider schema nesting.
fn visit(value: &Value, tracks: &mut Vec<Track>, depth: usize) {
    if tracks.len() >= MAX_TRACKS || depth > 48 {
        return;
    }
    if let Some(item) = value.get("musicResponsiveListItemRenderer") {
        let id = item
            .pointer("/playlistItemData/videoId")
            .or_else(|| item.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text/runs/0/navigationEndpoint/watchEndpoint/videoId"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let title = bounded_text(
            &item["flexColumns"][0]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"][0]
                ["text"],
        );
        let artist = bounded_text(
            &item["flexColumns"][1]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"][0]
                ["text"],
        );
        if valid_id(id) && !title.is_empty() && !tracks.iter().any(|track| track.id == id) {
            tracks.push(Track {
                id: id.to_owned(),
                title,
                artist,
            });
        }
        return;
    }
    match value {
        Value::Array(items) => {
            for item in items {
                visit(item, tracks, depth + 1);
                if tracks.len() >= MAX_TRACKS {
                    break;
                }
            }
        }
        Value::Object(items) => {
            for item in items.values() {
                visit(item, tracks, depth + 1);
                if tracks.len() >= MAX_TRACKS {
                    break;
                }
            }
        }
        _ => {}
    }
}
