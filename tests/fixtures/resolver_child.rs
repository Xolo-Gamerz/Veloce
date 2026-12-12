//! Fake CLI resolver: tests invocation and output handling, never contacts YouTube.
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert!(args.iter().any(|arg| arg == "--simulate"));
    assert!(args.iter().any(|arg| arg == "--ignore-config"));
    assert!(args.iter().any(|arg| arg == "--no-plugin-dirs"));
    assert!(args.iter().any(|arg| arg == "--no-js-runtimes"));
    assert!(args.windows(2).any(|pair| pair[0] == "-f" && pair[1] == "140"));
    assert!(args.windows(2).any(|pair| pair[0] == "--js-runtimes" && pair[1].starts_with("quickjs")));
    let id = args.last().unwrap().rsplit('=').next().unwrap();
    match id {
        "AAAAAAAAAAA" => println!(
            r#"{{"url":"https://r1.googlevideo.com/audio?expire=4102444800&signature=private-fixture","format_id":"140","protocol":"https","ext":"m4a","acodec":"mp4a.40.2","vcodec":"none","duration":120,"http_headers":{{"User-Agent":"fixture"}}}}"#
        ),
        "BBBBBBBBBBB" => {
            eprintln!("ERROR: Sign in to confirm you're not a bot. private-fixture");
            std::process::exit(1);
        }
        "CCCCCCCCCCC" => println!(
            r#"{{"url":"https://googlevideo.com.evil.test/audio?signature=private-fixture","format_id":"140","protocol":"https","ext":"m4a","acodec":"mp4a.40.2","vcodec":"none","http_headers":{{}}}}"#
        ),
        "DDDDDDDDDDD" => println!("{}", "x".repeat(40 * 1024)),
        _ => std::process::exit(1),
    }
}
