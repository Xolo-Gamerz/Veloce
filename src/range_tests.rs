use crate::range::RangeReader;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::TcpListener;
use std::thread;

#[test]
fn reads_and_seeks_across_ranges() {
    let (url, server) = fixture(
        &[
            "206 Partial Content\r\nContent-Range: bytes 0-4/5\r\nContent-Length: 5\r\n\r\nabcde",
            "206 Partial Content\r\nContent-Range: bytes 3-4/5\r\nContent-Length: 2\r\n\r\nde",
        ],
        &["bytes=0-65535", "bytes=3-4"],
    );
    let mut reader = RangeReader::open(&url).unwrap();
    let mut value = [0; 2];
    reader.read_exact(&mut value).unwrap();
    assert_eq!(&value, b"ab");
    reader.seek(SeekFrom::Start(3)).unwrap();
    let mut tail = Vec::new();
    reader.read_to_end(&mut tail).unwrap();
    assert_eq!(tail, b"de");
    server.join().unwrap();
}

#[test]
fn rejects_servers_that_ignore_ranges() {
    let (url, server) = fixture(
        &["200 OK\r\nContent-Length: 1\r\n\r\na"],
        &["bytes=0-65535"],
    );
    assert!(RangeReader::open(&url).is_err());
    server.join().unwrap();
}

#[test]
fn rejects_inconsistent_content_ranges() {
    let (url, server) = fixture(
        &["206 Partial Content\r\nContent-Range: bytes 1-3/4\r\nContent-Length: 3\r\n\r\nbcd"],
        &["bytes=0-65535"],
    );
    assert!(RangeReader::open(&url).is_err());
    server.join().unwrap();
}

#[test]
fn gives_permission_denied_for_http_403() {
    let (url, server) = fixture(
        &["403 Forbidden\r\nContent-Length: 0\r\n\r\n"],
        &["bytes=0-65535"],
    );
    let err = RangeReader::open(&url).err().expect("403 must fail");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(err.to_string().contains("HTTP 403"));
    server.join().unwrap();
}

fn fixture(
    responses: &'static [&'static str],
    ranges: &'static [&'static str],
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/fixture.wav", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        for (response, range) in responses.iter().zip(ranges) {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            assert!(
                String::from_utf8(request)
                    .unwrap()
                    .to_ascii_lowercase()
                    .contains(&format!("range: {range}\r\n"))
            );
            // Explicitly close the fixture connection so reqwest never tries
            // to reuse a socket that this one-request server immediately drops.
            let (headers, body) = response.split_once("\r\n\r\n").unwrap();
            write!(
                stream,
                "HTTP/1.1 {headers}\r\nConnection: close\r\n\r\n{body}"
            )
            .unwrap();
        }
    });
    (url, handle)
}

#[test]
fn rejects_short_body() {
    let (url, server) = fixture(
        &["206 Partial Content\r\nContent-Range: bytes 0-3/4\r\nContent-Length: 2\r\n\r\nab"],
        &["bytes=0-65535"],
    );
    let error = RangeReader::open(&url).err().unwrap();
    assert_eq!(error.to_string(), "inconsistent Content-Length");
    server.join().unwrap();
}

#[test]
fn retries_an_interrupted_body_without_splicing_partial_bytes() {
    let (url, server) = fixture(
        &[
            "206 Partial Content\r\nContent-Range: bytes 0-4/5\r\nContent-Length: 5\r\n\r\nxx",
            "206 Partial Content\r\nContent-Range: bytes 0-4/5\r\nContent-Length: 5\r\n\r\nabcde",
        ],
        &["bytes=0-65535", "bytes=0-65535"],
    );
    let mut reader = RangeReader::open(&url).unwrap();
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"abcde");
    server.join().unwrap();
}

#[test]
fn denial_after_interrupted_body_is_terminal() {
    let (url, server) = fixture(
        &[
            "206 Partial Content\r\nContent-Range: bytes 0-4/5\r\nContent-Length: 5\r\n\r\nxx",
            "401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
        ],
        &["bytes=0-65535", "bytes=0-65535"],
    );
    let error = RangeReader::open(&url).err().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    server.join().unwrap();
}

#[test]
fn rejects_oversized_body_without_content_length() {
    let (url, server) = fixture(
        &["206 Partial Content\r\nContent-Range: bytes 0-2/3\r\n\r\nabcd"],
        &["bytes=0-65535"],
    );
    let error = RangeReader::open(&url).err().unwrap();
    assert_eq!(error.to_string(), "range body length mismatch");
    server.join().unwrap();
}

#[test]
fn rejects_embedded_credentials_before_connecting() {
    let error = RangeReader::open("https://demo:secret@localhost/test")
        .err()
        .unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert!(!error.to_string().contains("secret"));
}

#[test]
fn large_public_audio_block_remains_bounded() {
    let (url, server) = fixture(
        &["206 Partial Content\r\nContent-Range: bytes 0-4/5\r\nContent-Length: 5\r\n\r\nabcde"],
        &["bytes=0-1048575"],
    );
    let mut reader = RangeReader::open_with_block(&url, 1024 * 1024).unwrap();
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"abcde");
    server.join().unwrap();
    assert!(RangeReader::open_with_block(&url, 1024 * 1024 + 1).is_err());
}

#[test]
fn retries_one_temporary_server_error() {
    let (url, server) = fixture(
        &[
            "503 Service Unavailable\r\nContent-Length: 0\r\n\r\n",
            "206 Partial Content\r\nContent-Range: bytes 0-4/5\r\nContent-Length: 5\r\n\r\nabcde",
        ],
        &["bytes=0-65535", "bytes=0-65535"],
    );
    let mut reader = RangeReader::open(&url).unwrap();
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"abcde");
    server.join().unwrap();
}

#[test]
fn does_not_retry_rate_limiting() {
    let (url, server) = fixture(
        &["429 Too Many Requests\r\nContent-Length: 0\r\n\r\n"],
        &["bytes=0-65535"],
    );
    let error = RangeReader::open(&url).err().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    server.join().unwrap();
}

#[test]
fn decoder_retries_do_not_repeat_denied_requests() {
    let (url, server) = fixture(
        &[
            "206 Partial Content\r\nContent-Range: bytes 0-4/5\r\nContent-Length: 5\r\n\r\nabcde",
            "403 Forbidden\r\nContent-Length: 0\r\n\r\n",
        ],
        &["bytes=0-65535", "bytes=3-4"],
    );
    let mut reader = RangeReader::open(&url).unwrap();
    reader.seek(SeekFrom::Start(3)).unwrap();
    let mut buffer = [0; 2];
    let first = reader.read(&mut buffer).unwrap_err();
    assert_eq!(first.kind(), std::io::ErrorKind::PermissionDenied);
    server.join().unwrap();
    // The server is closed. A second network request would fail with a
    // different error kind instead of returning the original denial.
    let second = reader.read(&mut buffer).unwrap_err();
    assert_eq!(second.kind(), first.kind());
    assert_eq!(second.to_string(), "media reader already failed");
}
