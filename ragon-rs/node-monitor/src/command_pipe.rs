//! An owned child pipe with a single reader. An idle writer never blocks a probe.
use std::io::{self, Read};

pub(crate) struct CommandPipe<P>(P);

#[cfg(unix)]
impl<P: std::os::fd::AsRawFd> CommandPipe<P> {
    pub(crate) fn new(pipe: P) -> io::Result<Self> {
        let fd = pipe.as_raw_fd();
        // SAFETY: the owned descriptor stays open for both calls.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(pipe))
    }

    pub(crate) fn wait_readable(&self, remaining: std::time::Duration) -> io::Result<()> {
        let mut fd = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = remaining
            .as_nanos()
            .div_ceil(1_000_000)
            .min(i32::MAX as u128) as i32;
        // SAFETY: fd is owned by self and the poll array has one entry.
        if unsafe { libc::poll(&mut fd, 1, millis) } == -1 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
impl<P: Read> Read for CommandPipe<P> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

#[cfg(windows)]
impl<P> CommandPipe<P> {
    pub(crate) fn new(pipe: P) -> io::Result<Self> {
        Ok(Self(pipe))
    }

    pub(crate) fn wait_readable(&self, remaining: std::time::Duration) -> io::Result<()> {
        std::thread::sleep(remaining.min(std::time::Duration::from_millis(2)));
        Ok(())
    }
}

#[cfg(windows)]
impl<P: Read + std::os::windows::io::AsRawHandle> Read for CommandPipe<P> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        use std::ptr::null_mut;
        use windows_sys::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED};
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;

        let mut available = 0;
        // SAFETY: the handle is owned, and only the available-byte count is requested.
        if unsafe {
            PeekNamedPipe(
                self.0.as_raw_handle() as _,
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            return match error.raw_os_error().map(|code| code as u32) {
                Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED) => Ok(0),
                _ => Err(error),
            };
        }
        if available == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        // No other reader can consume the bytes reported by PeekNamedPipe.
        let ready = buffer.len().min(available as usize);
        self.0.read(&mut buffer[..ready])
    }
}
