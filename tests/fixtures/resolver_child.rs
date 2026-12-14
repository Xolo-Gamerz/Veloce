//! Fake CLI resolver: tests invocation and output handling, never contacts YouTube.
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert!(args.iter().any(|arg| arg == "--ignore-config"));
    assert!(args.iter().any(|arg| arg == "--no-plugin-dirs"));
    assert!(args.iter().any(|arg| arg == "--no-js-runtimes"));
    assert!(args.iter().any(|arg| arg == "--no-remote-components"));
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "--extractor-retries" && pair[1] == "0")
    );
    if args.last().is_some_and(|arg| arg == "--version") {
        assert!(!args.iter().any(|arg| arg.contains("https://")));
        println!("2026.12.12");
        return;
    }
    if let Some(query) = args.last().and_then(|s| s.strip_prefix("ytsearch20:")) {
        assert!(args.iter().any(|arg| arg == "--flat-playlist"));
        assert!(args.iter().any(|arg| arg == "--simulate"));
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--playlist-items" && pair[1] == ":20")
        );
        assert!(args.windows(2).any(|pair| pair[0] == "--print"
            && pair[1] == include_str!("../../src/providers/search_template.txt")));
        assert!(
            !args
                .iter()
                .any(|arg| arg == "-o" || arg == "--no-simulate" || arg == "-f")
        );
        match query {
            "deny" => {
                eprintln!(
                    "ERROR: HTTP Error 403: Forbidden https://private.invalid/?sig=private-fixture"
                );
                std::process::exit(1);
            }
            "concurrent fixture" => {
                let gate =
                    std::path::PathBuf::from(std::env::var_os("VELOCE_TEST_PIPE_GATE").unwrap());
                assert!(gate.with_extension("pid").exists() && !gate.exists());
                println!(
                    r#"{{"id":"AAAAAAAAAAA","title":"Concurrent fixture","channel":"Fixture artist"}}"#
                );
            }
            "malformed" => println!("not-json"),
            "empty" => {}
            "fixture music" => {
                println!(
                    r#"{{"id":"AAAAAAAAAAA","title":"Fixture music","channel":"Fixture artist"}}"#
                );
                println!(r#"{{"id":"AAAAAAAAAAA","title":"Duplicate"}}"#);
                println!(
                    r#"{{"id":"BBBBBBBBBBB","title":"Second track","uploader":"Second artist","url":"https://private.invalid/?sig=private-fixture"}}"#
                );
            }
            _ => panic!("unexpected query"),
        }
        return;
    }
    let pipe = args
        .windows(2)
        .any(|pair| pair[0] == "-o" && pair[1] == "-");
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "-f"
                && pair[1] == if pipe { "140[protocol=https]" } else { "140" })
    );
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "--js-runtimes" && pair[1].starts_with("quickjs"))
    );
    let id = args.last().unwrap().rsplit('=').next().unwrap();
    if pipe {
        use std::io::Write;
        use std::time::{Duration, Instant};
        assert!(args.iter().any(|arg| arg == "--no-simulate"));
        assert!(args.iter().any(|arg| arg == "--no-part"));
        assert!(!args.iter().any(|arg| arg == "--paths"));
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--retries" && pair[1] == "0")
        );
        if id == "BBBBBBBBBBB" {
            eprintln!("ERROR: HTTP Error 403: Forbidden private-fixture");
            std::process::exit(1);
        }
        let duration = if id == "KKKKKKKKKKK" {
            std::env::var("VELOCE_TEST_PIPE_DURATION_LONG")
                .unwrap_or_else(|_| std::env::var("VELOCE_TEST_PIPE_DURATION").unwrap())
        } else {
            std::env::var("VELOCE_TEST_PIPE_DURATION").unwrap()
        };
        eprintln!(
            r#"VELOCE_META={{"format_id":"140","ext":"m4a","acodec":"mp4a.40.2","vcodec":"none","duration":{duration}}}"#
        );
        if id == "RRRRRRRRRRR" {
            eprintln!(
                "ERROR: unable to download video data: HTTP Error 403: Forbidden https://private.invalid/?sig=private-fixture"
            );
            std::process::exit(1);
        }
        let fixture = if id == "KKKKKKKKKKK" {
            std::env::var_os("VELOCE_TEST_PIPE_AAC_LONG")
                .unwrap_or_else(|| std::env::var_os("VELOCE_TEST_PIPE_AAC").unwrap())
        } else {
            std::env::var_os("VELOCE_TEST_PIPE_AAC").unwrap()
        };
        let bytes = std::fs::read(fixture).unwrap();
        let gate = std::path::PathBuf::from(std::env::var_os("VELOCE_TEST_PIPE_GATE").unwrap());
        std::fs::write(gate.with_extension("pid"), std::process::id().to_string()).unwrap();
        if id == "JJJJJJJJJJJ" {
            // Model a stalled resolver after spawn, before any media arrives.
            std::thread::sleep(Duration::from_secs(30));
            std::process::exit(3);
        }
        if matches!(id, "SSSSSSSSSSS" | "TTTTTTTTTTT" | "UUUUUUUUUUU") {
            let mut log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(gate.with_extension("launches"))
                .unwrap();
            writeln!(log, "{id}").unwrap();
            drop(log);
            if id == "TTTTTTTTTTT" {
                std::thread::sleep(Duration::from_millis(900));
            }
            if id == "UUUUUUUUUUU" {
                std::thread::sleep(Duration::from_millis(300));
            }
        }
        let mut out = std::io::stdout().lock();
        let split = bytes.len() / 2;
        if id == "QQQQQQQQQQQ" {
            let marker = gate.with_extension("attempt");
            let count: u32 = std::fs::read_to_string(&marker)
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0)
                + 1;
            std::fs::write(marker, count.to_string()).unwrap();
            // Keep each job observable for several 100 ms sampler periods.
            // Only this test producer is delayed; production sampling and
            // the exact-byte injection threshold remain unchanged.
            std::thread::sleep(Duration::from_millis(500));
            if count == 1 {
                out.write_all(&bytes[..split]).unwrap();
                out.flush().unwrap();
                std::thread::sleep(Duration::from_secs(30));
                std::process::exit(3);
            }
            out.write_all(&bytes).unwrap();
            out.flush().unwrap();
            return;
        }
        if matches!(
            id,
            "LLLLLLLLLLL" | "MMMMMMMMMMM" | "NNNNNNNNNNN" | "OOOOOOOOOOO" | "PPPPPPPPPPP"
        ) {
            let marker = gate.with_extension("attempt");
            let count: u32 = std::fs::read_to_string(&marker)
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0)
                + 1;
            std::fs::write(marker, count.to_string()).unwrap();
            if count == 1 || id == "PPPPPPPPPPP" {
                out.write_all(&bytes[..split]).unwrap();
                out.flush().unwrap();
                if id == "NNNNNNNNNNN" {
                    eprintln!("ERROR: HTTP Error 403: Forbidden private-fixture");
                } else {
                    eprintln!("ERROR: Connection reset by peer private-fixture");
                }
                std::process::exit(1);
            }
            if id == "MMMMMMMMMMM" {
                let mut changed = bytes.clone();
                changed[0] ^= 1;
                // Do not panic on intentional cancellation after mismatch.
                let _ = out.write_all(&changed);
            } else if id == "OOOOOOOOOOO" {
                out.write_all(&bytes[..split / 2]).unwrap();
            } else {
                out.write_all(&bytes).unwrap();
            }
            let _ = out.flush();
            return;
        }
        out.write_all(&bytes[..split]).unwrap();
        out.flush().unwrap();
        let start = Instant::now();
        while !gate.exists() {
            if start.elapsed() > Duration::from_secs(12) {
                std::process::exit(2);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if id == "EEEEEEEEEEE" {
            eprintln!("ERROR: HTTP Error 403: Forbidden private-fixture");
            std::process::exit(1);
        }
        if id == "FFFFFFFFFFF" {
            eprintln!("ERROR: Content too short: private-fixture");
            std::process::exit(1);
        }
        if id == "GGGGGGGGGGG" {
            eprintln!("ERROR: Read timed out: private-fixture");
            std::process::exit(1);
        }
        if id == "HHHHHHHHHHH" {
            eprintln!("ERROR: unexpected private-fixture");
            std::process::exit(7);
        }
        if id == "IIIIIIIIIII" {
            return;
        }
        out.write_all(&bytes[split..]).unwrap();
        out.flush().unwrap();
        return;
    }
    if args.iter().any(|arg| arg == "--no-simulate") {
        assert!(!args.iter().any(|arg| arg == "--simulate"));
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--retries" && pair[1] == "0")
        );
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--fixup" && pair[1] == "never")
        );
        let directory = args
            .windows(2)
            .find(|pair| pair[0] == "--paths")
            .map(|pair| std::path::Path::new(&pair[1]))
            .unwrap();
        let file = directory.join("audio.m4a");
        match id {
            "AAAAAAAAAAA" | "EEEEEEEEEEE" => {
                std::fs::copy(std::env::var_os("VELOCE_TEST_AAC").unwrap(), file).unwrap();
                let duration = if id == "EEEEEEEEEEE" {
                    "120".to_string()
                } else {
                    std::env::var("VELOCE_TEST_AAC_DURATION").unwrap()
                };
                println!(
                    r#"{{"format_id":"140","ext":"m4a","acodec":"mp4a.40.2","vcodec":"none","duration":{duration}}}"#
                );
            }
            "BBBBBBBBBBB" => {
                std::fs::write(directory.join("audio.m4a.part"), b"partial").unwrap();
                eprintln!("ERROR: HTTP Error 403: Forbidden private-fixture");
                std::process::exit(1);
            }
            "CCCCCCCCCCC" => println!(
                r#"{{"format_id":"140","ext":"m4a","acodec":"mp4a.40.2","vcodec":"none","duration":120}}"#
            ),
            _ => std::process::exit(1),
        }
        return;
    }
    assert!(args.iter().any(|arg| arg == "--simulate"));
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
