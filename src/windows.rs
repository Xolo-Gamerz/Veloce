use std::ffi::{c_char, c_int, c_void};
use std::ptr::{null, null_mut};
use windows_sys::Win32::System::{
    ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
    Threading::{GetCurrentProcess, GetProcessHandleCount},
};

#[link(name = "winsqlite3", kind = "raw-dylib")]
unsafe extern "C" {
    fn sqlite3_open(name: *const c_char, db: *mut *mut c_void) -> c_int;
    fn sqlite3_exec(
        db: *mut c_void,
        sql: *const c_char,
        callback: *const c_void,
        context: *mut c_void,
        error: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
}

pub fn sqlite_probe() -> super::Result<()> {
    let mut db = null_mut();
    // SAFETY: SQLite owns the local handle, both strings live through the calls.
    // No callbacks or error allocations are requested. Close even on open failure.
    let status = unsafe {
        let result = sqlite3_open(c":memory:".as_ptr(), &mut db);
        let status = if result == 0 {
            sqlite3_exec(db, c"CREATE TABLE tracks(id INTEGER PRIMARY KEY); INSERT INTO tracks VALUES(1); SELECT id FROM tracks;".as_ptr(),
                         null(), null_mut(), null_mut())
        } else {
            result
        };
        sqlite3_close(db);
        status
    };
    if status != 0 {
        return Err(format!("Windows SQLite probe failed ({status})").into());
    }
    println!("sqlite=ok");
    Ok(())
}

pub fn snapshot() -> super::Result<serde_json::Value> {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = std::mem::size_of_val(&counters) as u32;
    counters.cb = size;
    let mut handles = 0u32;
    // SAFETY: both output buffers are valid and GetCurrentProcess is a pseudo-handle.
    let ok = unsafe {
        let process = GetCurrentProcess();
        K32GetProcessMemoryInfo(process, (&raw mut counters).cast(), size) != 0
            && GetProcessHandleCount(process, &mut handles) != 0
    };
    if !ok {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(serde_json::json!({
        "working_set_bytes": counters.WorkingSetSize,
        "private_bytes": counters.PrivateUsage,
        "peak_working_set_bytes": counters.PeakWorkingSetSize,
        "handles": handles,
    }))
}

pub fn memory() -> super::Result<()> {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = std::mem::size_of_val(&counters) as u32;
    counters.cb = size;
    // SAFETY: the EX layout extends the base counters and the size describes the full buffer.
    let ok =
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut counters).cast(), size) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    println!(
        "working_peak={} commit_peak={} private={}",
        counters.PeakWorkingSetSize, counters.PeakPagefileUsage, counters.PrivateUsage
    );
    Ok(())
}

/// Short, opt-in WASAPI/CPAL output-path probe.
///
/// Successfully opening the stream and draining the source does NOT establish
/// that a listener heard audio; that requires a real endpoint + loopback.
pub fn device_smoke() -> super::Result<()> {
    use rodio::{Sink, Source, source::SineWave};
    use std::time::Duration;

    let stream = rodio::OutputStreamBuilder::open_default_stream()
        .map_err(|err| format!("no usable Windows audio output endpoint: {err}"))?;
    let sink = Sink::connect_new(stream.mixer());
    sink.append(
        SineWave::new(440.0)
            .take_duration(Duration::from_millis(250))
            .amplify(0.02),
    );
    sink.sleep_until_end();
    println!("audio_output_stream=opened; audible_output=unverified");
    Ok(())
}
