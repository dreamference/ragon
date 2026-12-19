//! A stand-in for a job's command, for a job process gone wrong (tests/job_drills.rs) and for the
//! Mac Seatbelt probes (tests/mac_sandbox.rs). Arguments after a mode's own are ignored where
//! `server job exec ... <id>` is replaced (`hang`, `alloc`).
//!
//! - `sleep MS`: sleeps MS milliseconds, then exits 0;
//! - `print TEXT`: prints TEXT and exits 0;
//! - `write FILE [TEXT]`: writes TEXT (or `"standin\n"`) to FILE; exits 0 (`allowed:`) or 1 (`denied:`);
//! - `read FILE`, `list DIR`: probes filesystem access; exits 0 (`allowed:`) or 1 (`denied:`);
//! - `connect HOST:PORT`, `connect-unix PATH`, `resolve HOST`: probes network/socket access;
//! - `metal` (macOS): asks Metal for the default GPU device (`MTLCreateSystemDefaultDevice`);
//! - `stubborn MS` (Unix): ignores SIGTERM, then sleeps MS milliseconds (only SIGKILL stops it);
//! - `spawn MS`: spawns a child `sleep MS` and sleeps MS milliseconds;
//! - `exit N`: exits with N;
//! - `alloc MB`: allocates and touches MB mebibytes 16 at a time, then holds them;
//! - `hang`: sleeps for an hour and ignores the stop file.

use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

#[cfg(unix)]
unsafe extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
}

// Metal opens the GPU's IOKit user client to create the device, so a profile that denies the
// user-client classes leaves it null.
#[cfg(target_os = "macos")]
#[link(name = "Metal", kind = "framework")]
unsafe extern "C" {
    fn MTLCreateSystemDefaultDevice() -> *mut std::ffi::c_void;
}

#[cfg(unix)]
const SIGTERM: i32 = 15;
#[cfg(unix)]
const SIG_IGN: usize = 1;

fn report<T, E: std::fmt::Display>(what: &str, result: Result<T, E>) -> i32 {
    match result {
        Ok(_) => {
            println!("allowed: {what}");
            0
        }
        Err(e) => {
            println!("denied: {what}: {e}");
            1
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    let number = |i: usize| arg(i).parse::<u64>().unwrap_or_else(|_| panic!("argument {i} needs a number"));
    let millis = |i: usize| Duration::from_millis(args.get(i).and_then(|s| s.parse().ok()).unwrap_or(3_600_000));
    let code = match arg(0).as_str() {
        "sleep" => {
            std::thread::sleep(millis(1));
            0
        }
        "print" => {
            println!("{}", arg(1));
            0
        }
        "write" if args.len() >= 2 => {
            let path = arg(1);
            let content = args.get(2).map(String::as_bytes).unwrap_or(b"standin\n");
            report(&format!("write {path}"), std::fs::write(&path, content))
        }
        "read" if args.len() >= 2 => {
            let path = arg(1);
            report(&format!("read {path}"), std::fs::read(&path))
        }
        "list" if args.len() >= 2 => {
            let path = arg(1);
            report(&format!("list {path}"), std::fs::read_dir(&path))
        }
        "connect" if args.len() >= 2 => {
            let addr = arg(1);
            report(
                &format!("connect {addr}"),
                addr.to_socket_addrs()
                    .and_then(|mut a| a.next().ok_or_else(|| std::io::Error::other("no address")))
                    .and_then(|a| TcpStream::connect_timeout(&a, Duration::from_secs(3))),
            )
        }
        #[cfg(unix)]
        "connect-unix" if args.len() >= 2 => {
            let path = arg(1);
            report(&format!("connect-unix {path}"), std::os::unix::net::UnixStream::connect(&path))
        }
        "resolve" if args.len() >= 2 => {
            let host = arg(1);
            report(
                &format!("resolve {host}"),
                (host.as_str(), 443)
                    .to_socket_addrs()
                    .and_then(|mut a| a.next().ok_or_else(|| std::io::Error::other("no address"))),
            )
        }
        #[cfg(target_os = "macos")]
        "metal" => {
            // SAFETY: no arguments; the returned pointer (or null) is only compared against null.
            let device = unsafe { MTLCreateSystemDefaultDevice() };
            report("metal device", if device.is_null() { Err("none") } else { Ok(()) })
        }
        #[cfg(unix)]
        "stubborn" => {
            // SAFETY: installs SIG_IGN for SIGTERM; no handler code runs.
            unsafe { signal(SIGTERM, SIG_IGN) };
            println!("ignoring SIGTERM");
            let _ = std::io::stdout().flush();
            std::thread::sleep(millis(1));
            0
        }
        "spawn" => {
            let me = std::env::current_exe().expect("own path");
            let ms = args.get(1).cloned().unwrap_or_else(|| "3600000".into());
            match std::process::Command::new(me).args(["sleep", &ms]).spawn() {
                Ok(child) => println!("child {}", child.id()),
                Err(e) => println!("no child: {e}"),
            }
            let _ = std::io::stdout().flush();
            std::thread::sleep(millis(1));
            0
        }
        "exit" => std::process::exit(number(1) as i32),
        "alloc" => {
            alloc(number(1));
            0
        }
        "hang" => {
            std::thread::sleep(Duration::from_secs(3600));
            0
        }
        other => {
            eprintln!("unknown mode {other:?}");
            2
        }
    };
    std::process::exit(code);
}

fn alloc(mebibytes: u64) {
    const CHUNK: usize = 16 << 20;
    let mut held: Vec<Vec<u8>> = Vec::new();
    let mut total = 0u64;
    while total < mebibytes << 20 {
        let mut chunk: Vec<u8> = Vec::new();
        if chunk.try_reserve_exact(CHUNK).is_err() {
            eprintln!("allocation refused after {} MiB", total >> 20);
            break;
        }
        chunk.resize(CHUNK, 1);
        // Touch every page so the memory is committed and resident.
        for i in (0..CHUNK).step_by(4096) {
            chunk[i] = (i & 0xff) as u8;
        }
        total += CHUNK as u64;
        held.push(chunk);
    }
    println!("holding {} MiB", total >> 20);
    std::thread::sleep(Duration::from_secs(3600));
    std::hint::black_box(&held);
}
