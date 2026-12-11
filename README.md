# Veloce

Veloce starts as a native Windows x64 command-line WAV playback prototype.

Download the `veloce-windows-x64` artifact from a successful Windows x64 Actions run
and extract `veloce.exe`. Version tags publish the executable directly to GitHub Releases.

```powershell
.\veloce.exe --help
.\veloce.exe play "C:\Music\example.wav"
.\veloce.exe play "https://your-server.example/example.wav"
```

The remote server must respond to byte-range requests with HTTP 206. The prototype reads
one bounded 64 KiB range at a time and queues at most four quarter-second PCM blocks.
It targets the default Windows audio device. The test suite exercises transport with a
loopback HTTP server and runs without audio hardware.

Run `cargo test --locked` for the transport tests. Native playback and the runtime
memory target still need measurements on Windows hardware.
