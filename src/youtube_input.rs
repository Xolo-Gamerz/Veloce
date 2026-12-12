//! Normalize explicit YouTube video references without forwarding arbitrary URLs.
use veloce::providers::{ProviderError, Result};

fn valid(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn video_id(input: &str) -> Result<String> {
    if valid(input) {
        return Ok(input.to_owned());
    }
    if input.len() > 2048 {
        return Err(ProviderError::InvalidInput);
    }
    let url = reqwest::Url::parse(input).map_err(|_| ProviderError::InvalidInput)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some_and(|port| port != 443)
    {
        return Err(ProviderError::InvalidInput);
    }
    let id = match url.host_str() {
        Some("youtube.com" | "www.youtube.com" | "music.youtube.com" | "m.youtube.com")
            if url.path() == "/watch" =>
        {
            let mut ids = url
                .query_pairs()
                .filter(|(key, _)| key == "v")
                .map(|(_, value)| value.into_owned());
            let id = ids.next().ok_or(ProviderError::InvalidInput)?;
            if ids.next().is_some() {
                return Err(ProviderError::InvalidInput);
            }
            id
        }
        Some("youtu.be") => url.path().trim_start_matches('/').to_owned(),
        _ => return Err(ProviderError::InvalidInput),
    };
    if valid(&id) {
        Ok(id)
    } else {
        Err(ProviderError::InvalidInput)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_video_ids_and_watch_links() {
        for input in [
            "AAAAAAAAAAA",
            "https://youtube.com/watch?v=AAAAAAAAAAA",
            "https://www.youtube.com/watch?v=AAAAAAAAAAA&list=PLexample",
            "https://music.youtube.com/watch?v=AAAAAAAAAAA",
            "https://youtu.be/AAAAAAAAAAA?t=20",
        ] {
            assert_eq!(video_id(input).unwrap(), "AAAAAAAAAAA");
        }
    }

    #[test]
    fn rejects_non_video_or_ambiguous_links() {
        for input in [
            "https://youtube.com.evil.test/watch?v=AAAAAAAAAAA",
            "https://user@youtube.com/watch?v=AAAAAAAAAAA",
            "http://youtube.com/watch?v=AAAAAAAAAAA",
            "https://youtube.com:8443/watch?v=AAAAAAAAAAA",
            "https://youtube.com/playlist?list=AAAAAAAAAAA",
            "https://youtube.com/watch?v=AAAAAAAAAAA&v=BBBBBBBBBBB",
            "https://youtu.be/AAAAAAAAAAA/extra",
            "https://youtu.be/short",
            "--help",
        ] {
            assert_eq!(video_id(input), Err(ProviderError::InvalidInput));
        }
    }
}
