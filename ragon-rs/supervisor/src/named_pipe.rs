//! The local pipe on which a Windows node's service answers the account that is paired. Which
//! accounts may ask is the pipe's own access list ([`access_list`]): Windows checks it when a caller
//! opens the pipe, so an account that is not named never gets a byte through. (The other way, to
//! take on the caller's identity, works only after something was read from it.) Callers on other
//! machines are refused, and the pipe has one instance, made by the service: when somebody else
//! already holds the name, the service does not open it.
//!
//! The caller checks the other end too: any account can make a pipe while the service is not
//! running, so [`call`] sends nothing before it knows that the service's process answers, and takes
//! no answer unless that is still so while the same connection is open ([`ask_live`]).

use std::io;

const SYSTEM: &str = "S-1-5-18";
const ADMINISTRATORS: &str = "S-1-5-32-544";
/// Read and write, without the right to make another instance of the pipe.
pub const RIGHTS: u32 = 0x0012_019B;

/// The pipe of the node service with this name.
pub fn name(service: &str) -> String {
    format!(r"\\.\pipe\ragon-{service}-cluster")
}

/// The access list of the pipe: SYSTEM, the administrators and `accounts` (SIDs), and nobody else.
///
/// The network group is not refused: a login over SSH with a key belongs to it, and that is how a
/// primary reaches the paired account.
///
/// # Errors
/// One of `accounts` is not a SID.
pub fn access_list(accounts: &[String]) -> Result<String, String> {
    let mut list = String::from("D:P");
    for sid in [SYSTEM, ADMINISTRATORS].into_iter().chain(accounts.iter().map(String::as_str)) {
        let plain = sid.strip_prefix("S-1-").is_some_and(|rest| rest.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())));
        if !plain {
            return Err(format!("{sid:?} is no account's SID"));
        }
        list.push_str(&format!("(A;;0x{RIGHTS:x};;;{sid})"));
    }
    Ok(list)
}

/// The other end of an open connection.
pub trait Peer {
    /// The process that holds the other end. An error once the connection is gone.
    fn process(&self) -> io::Result<u32>;
    /// Sends one line; the line that comes back.
    fn ask(&mut self, line: &str) -> io::Result<String>;
}

/// Asks `peer`, which has to be the process that `server` names, before the question and after the
/// answer. The connection is open all the while: a service that was started again in between is
/// another process behind another connection, and this one is gone.
///
/// # Errors
/// There is no answer, or it is not the one of the process that `server` names.
pub fn ask_live(peer: &mut dyn Peer, server: &dyn Fn() -> io::Result<u32>, line: &str) -> io::Result<String> {
    let check = |peer: &dyn Peer| {
        let named = server()?;
        if peer.process()? == named { Ok(()) } else { Err(io::Error::other("another program holds its pipe")) }
    };
    check(peer)?;
    let answer = peer.ask(line)?;
    check(peer)?;
    Ok(answer)
}

#[cfg(windows)]
pub use windows::{Caller, Listener, call};

#[cfg(windows)]
mod windows {
    use std::fs::{File, OpenOptions};
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::null_mut;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{
        ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, WriteFile,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, PIPE_NOWAIT, PeekNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, SetNamedPipeHandleState,
    };

    const BUFFER: u32 = 64 * 1024;
    /// A pipe that does not wait takes a piece whole or not at all.
    const PIECE: usize = 4096;
    const PAUSE: Duration = Duration::from_millis(5);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn code(error: &io::Error) -> u32 {
        error.raw_os_error().unwrap_or_default() as u32
    }

    /// The service's end.
    pub struct Listener(OwnedHandle);

    impl Listener {
        /// Makes the pipe `name` with this access list ([`super::access_list`]).
        ///
        /// # Errors
        /// The list cannot be read, or the pipe is there already.
        pub fn open(name: &str, access_list: &str) -> io::Result<Listener> {
            let (name, list) = (wide(name), wide(access_list));
            let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
            // SAFETY: both texts end in a NUL; the descriptor is freed once, after the pipe was made
            // with a copy of it; the new handle is owned by the Listener alone.
            unsafe {
                if ConvertStringSecurityDescriptorToSecurityDescriptorW(list.as_ptr(), SDDL_REVISION_1, &mut descriptor, null_mut()) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let attributes =
                    SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor, bInheritHandle: 0 };
                let handle = CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    BUFFER,
                    BUFFER,
                    0,
                    &attributes,
                );
                let error = io::Error::last_os_error();
                LocalFree(descriptor.cast());
                if handle == INVALID_HANDLE_VALUE { Err(error) } else { Ok(Listener(OwnedHandle::from_raw_handle(handle as _))) }
            }
        }

        fn handle(&self) -> HANDLE {
            self.0.as_raw_handle() as HANDLE
        }

        /// Waits for a caller and serves it; it is let go when it has read the answer, or after
        /// `limit`, whatever it does.
        ///
        /// # Errors
        /// The caller was not served.
        pub fn serve_next(&self, limit: Duration, serve: impl FnOnce(&mut Caller) -> io::Result<()>) -> io::Result<()> {
            // SAFETY: an open server end, without an overlapped structure.
            let came = if unsafe { ConnectNamedPipe(self.handle(), null_mut()) } != 0 {
                Ok(())
            } else {
                let error = io::Error::last_os_error();
                if code(&error) == ERROR_PIPE_CONNECTED { Ok(()) } else { Err(error) }
            };
            let served = came.and_then(|()| self.wait_mode(PIPE_NOWAIT)).and_then(|()| {
                let mut caller = Caller { pipe: self, until: Instant::now() + limit };
                serve(&mut caller)?;
                // What it has not read yet is lost when it is let go.
                while caller.read(&mut [0; 64])? != 0 {}
                Ok(())
            });
            // For the next caller, and while this one is there: a pipe without one may not take it.
            let waits = self.wait_mode(PIPE_WAIT);
            // SAFETY: an open server end.
            unsafe { DisconnectNamedPipe(self.handle()) };
            served.and(waits)
        }

        fn wait_mode(&self, mode: u32) -> io::Result<()> {
            let mode = PIPE_READMODE_BYTE | mode;
            // SAFETY: an open pipe and one number that outlives the call.
            if unsafe { SetNamedPipeHandleState(self.handle(), &mode, null_mut(), null_mut()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    /// The other end of the pipe, for as long as it has time.
    pub struct Caller<'a> {
        pipe: &'a Listener,
        until: Instant,
    }

    impl Caller<'_> {
        /// The client process of this connection, as reported by Windows.
        ///
        /// # Errors
        /// Windows could not identify the client.
        pub fn process(&self) -> io::Result<u32> {
            let mut pid = 0;
            // SAFETY: the connected server handle and output live throughout the call.
            if unsafe { GetNamedPipeClientProcessId(self.pipe.handle(), &mut pid) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(pid)
        }

        fn pause(&self) -> io::Result<()> {
            if Instant::now() >= self.until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(PAUSE);
            Ok(())
        }
    }

    impl Read for Caller<'_> {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            loop {
                let mut count = 0;
                // SAFETY: an open pipe and a buffer of the length given.
                let read = unsafe { ReadFile(self.pipe.handle(), bytes.as_mut_ptr().cast(), bytes.len() as u32, &mut count, null_mut()) };
                if read == 0 {
                    let error = io::Error::last_os_error();
                    match code(&error) {
                        ERROR_BROKEN_PIPE => return Ok(0),
                        ERROR_NO_DATA => {}
                        _ => return Err(error),
                    }
                } else if count > 0 || bytes.is_empty() {
                    return Ok(count as usize);
                }
                self.pause()?;
            }
        }
    }

    impl Write for Caller<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let piece = &bytes[..bytes.len().min(PIECE)];
            loop {
                let mut count = 0;
                // SAFETY: an open pipe and a buffer of the length given.
                if unsafe { WriteFile(self.pipe.handle(), piece.as_ptr().cast(), piece.len() as u32, &mut count, null_mut()) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                if count > 0 || piece.is_empty() {
                    return Ok(count as usize);
                }
                self.pause()?;
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Sends one line to the process that serves the pipe `name`, which has to be the one that
    /// `server` names while the pipe is open ([`super::ask_live`]); the line it answers.
    ///
    /// # Errors
    /// `PermissionDenied`: this account may not ask. Any other: there is no answer.
    pub fn call(name: &str, server: impl Fn() -> io::Result<u32> + Send + 'static, line: &str, limit: Duration) -> io::Result<String> {
        let (name, line) = (name.to_string(), line.to_string());
        let (answer, answered) = std::sync::mpsc::channel();
        // A read of a pipe has no time limit of its own, so it is given a thread to wait in.
        std::thread::Builder::new().name("node-pipe".into()).spawn(move || {
            let asked = open(&name, Instant::now() + limit).and_then(|pipe| super::ask_live(&mut Server(pipe), &server, &line));
            let _ = answer.send(asked);
        })?;
        answered.recv_timeout(limit).unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
    }

    fn open(name: &str, until: Instant) -> io::Result<File> {
        loop {
            // Whatever answers learns who asks, and cannot act as it.
            let opened = OpenOptions::new().read(true).write(true).access_mode(super::RIGHTS).security_qos_flags(SECURITY_IDENTIFICATION).open(name);
            match opened {
                // Another caller is being served.
                Err(error) if code(&error) == ERROR_PIPE_BUSY && Instant::now() < until => std::thread::sleep(PAUSE),
                opened => return opened,
            }
        }
    }

    /// The caller's end.
    struct Server(File);

    impl super::Peer for Server {
        fn process(&self) -> io::Result<u32> {
            let pipe = self.0.as_raw_handle() as HANDLE;
            let mut process = 0;
            // SAFETY: an open pipe; no buffer is given to the first call, and the number outlives the
            // second. The first one fails when the other end is gone.
            let known = unsafe {
                PeekNamedPipe(pipe, null_mut(), 0, null_mut(), null_mut(), null_mut()) != 0
                    && GetNamedPipeServerProcessId(pipe, &mut process) != 0
            };
            if known { Ok(process) } else { Err(io::Error::last_os_error()) }
        }

        fn ask(&mut self, line: &str) -> io::Result<String> {
            self.0.write_all(line.as_bytes())?;
            let mut answer = String::new();
            BufReader::new(&self.0).read_line(&mut answer)?;
            if answer.is_empty() { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(answer) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pipe_admits_the_named_accounts_and_nobody_else() {
        let (service, paired) = ("S-1-5-80-1-2-3-4-5", "S-1-5-21-7-8-9-1001");
        let list = access_list(&[service.into(), paired.into()]).unwrap();
        // Protected: nothing is inherited. Every entry allows, with the same rights.
        let entries: Vec<&str> = list.strip_prefix("D:P(").unwrap().strip_suffix(')').unwrap().split(")(").collect();
        let admitted: Vec<&str> = entries.iter().map(|entry| entry.strip_prefix("A;;0x12019b;;;").unwrap()).collect();
        assert_eq!(admitted, [SYSTEM, ADMINISTRATORS, service, paired]);
        const CREATE_PIPE_INSTANCE: u32 = 4;
        assert_eq!(RIGHTS & CREATE_PIPE_INSTANCE, 0);
    }

    #[test]
    fn what_is_no_account_never_gets_into_the_list() {
        for bad in ["", "WD", "S-1-", "S-1-5-", "S-1-5-18)(A;;GA;;;WD", "RagonJob"] {
            assert!(access_list(&[bad.into()]).is_err(), "{bad}");
        }
    }

    /// Tracker #3657: the service is another one, or gone, at one of the steps of a question.
    #[test]
    fn an_answer_counts_only_while_the_same_service_is_at_the_other_end() {
        use std::cell::Cell;
        struct End<'a> {
            process: u32,
            gone: &'a Cell<bool>,
            asked: &'a Cell<u32>,
            during: &'a dyn Fn(),
        }
        impl Peer for End<'_> {
            fn process(&self) -> io::Result<u32> {
                if self.gone.get() { Err(io::ErrorKind::BrokenPipe.into()) } else { Ok(self.process) }
            }
            fn ask(&mut self, _: &str) -> io::Result<String> {
                self.asked.set(self.asked.get() + 1);
                (self.during)();
                Ok("off\n".into())
            }
        }
        // The service manager's process before and after the answer; whether the connection is gone
        // by then, as it is when that process ended, whatever number the next one has.
        for (before, after, gone, asked, counts) in [
            (Some(7), Some(7), false, 1, true),
            (Some(8), Some(8), false, 0, false),
            (None, None, false, 0, false),
            (Some(7), Some(8), false, 1, false),
            (Some(7), None, false, 1, false),
            (Some(7), Some(7), true, 1, false),
        ] {
            let (service, broken, count) = (Cell::new(before), Cell::new(false), Cell::new(0));
            let during = || {
                service.set(after);
                broken.set(gone);
            };
            let mut end = End { process: 7, gone: &broken, asked: &count, during: &during };
            let answer = ask_live(&mut end, &|| service.get().ok_or(io::ErrorKind::NotConnected.into()), "level\n");
            assert_eq!(answer.is_ok(), counts, "{before:?}, then {after:?}, gone {gone}: {answer:?}");
            assert_eq!(count.get(), asked, "nothing is sent to another program");
        }
    }

    /// Needs no administrator: this account asks itself.
    #[cfg(windows)]
    #[test]
    fn a_caller_is_answered_by_the_process_it_expects_and_by_no_other() {
        use std::io::{BufRead, BufReader, Write};
        use std::time::Duration;
        const LIMIT: Duration = Duration::from_secs(20);
        let pipe = name(&format!("test-{}", std::process::id()));
        let list = access_list(&[crate::windows_service::current_user_sid().unwrap()]).unwrap();
        let listener = Listener::open(&pipe, &list).unwrap();
        assert!(Listener::open(&pipe, &list).is_err(), "one instance only");
        std::thread::spawn(move || {
            loop {
                let _ = listener.serve_next(Duration::from_secs(5), |caller| {
                    let mut line = String::new();
                    BufReader::new(&mut *caller).read_line(&mut line)?;
                    caller.write_all(line.to_uppercase().as_bytes())
                });
            }
        });
        let me = std::process::id();
        // More than the pipe holds, both ways.
        let long = format!("{}\n", "x".repeat(300_000));
        assert_eq!(call(&pipe, move || Ok(me), &long, LIMIT).unwrap(), long.to_uppercase());
        assert!(call(&pipe, move || Ok(me + 1), "a\n", LIMIT).unwrap_err().to_string().contains("another program"));
        assert_eq!(call(&pipe, move || Ok(me), "again\n", LIMIT).unwrap(), "AGAIN\n");
    }

    #[cfg(windows)]
    #[test]
    fn an_account_that_is_not_named_cannot_open_the_pipe() {
        // SYSTEM alone would leave an elevated test in: the list here names one service only.
        let pipe = name(&format!("test-closed-{}", std::process::id()));
        let _listener = Listener::open(&pipe, &format!("D:P(A;;0x{RIGHTS:x};;;S-1-5-80-1-2-3-4-5)")).unwrap();
        let refused = call(&pipe, || Ok(std::process::id()), "a\n", std::time::Duration::from_secs(20)).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
    }
}
