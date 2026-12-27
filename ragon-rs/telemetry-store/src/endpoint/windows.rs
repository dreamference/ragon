//! A named pipe that lets in this account only and no remote client. Its name carries a digest of the
//! folder, so two folders do not share one.

use crate::Config;
use ragon_log::telemetry::{own_sid, pipe_client_sid, pipe_name};
use std::io::{self, ErrorKind};
use std::os::windows::io::AsHandle;
use std::ptr::null_mut;
use tokio::io::AsyncReadExt;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

pub(crate) struct Endpoint {
    pub(crate) component: &'static str,
    name: String,
    /// The account of this store.
    sid: String,
    /// The instance that the next client gets.
    waiting: NamedPipeServer,
}

impl Endpoint {
    /// Fails when anybody has a pipe of this name.
    pub(crate) fn bind(config: &Config, component: &'static str) -> io::Result<Endpoint> {
        let name = pipe_name(&config.dir, component);
        let said = |e: io::Error| io::Error::new(e.kind(), format!("{name}: {e}"));
        let sid = own_sid().map_err(said)?;
        let waiting = instance(&name, &sid, true).map_err(said)?;
        Ok(Endpoint {
            component,
            name,
            sid,
            waiting,
        })
    }

    /// The next peer. Who it is shows only once something was read, so [`Conn::read`] refuses here what
    /// a Unix socket refuses at once.
    pub(crate) async fn accept(&mut self) -> io::Result<Option<Conn>> {
        self.waiting.connect().await?;
        let next = instance(&self.name, &self.sid, false)?;
        Ok(Some(Conn {
            pipe: std::mem::replace(&mut self.waiting, next),
            sid: Some(self.sid.clone()),
        }))
    }
}

fn instance(name: &str, sid: &str, first: bool) -> io::Result<NamedPipeServer> {
    let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid})\0").encode_utf16().collect();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: a NUL-terminated text, and a descriptor that lives until the pipe is made.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let made = ServerOptions::new()
            .access_outbound(false)
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(name, (&raw mut attributes).cast());
        LocalFree(descriptor.cast());
        made
    }
}

pub(crate) struct Conn {
    pipe: NamedPipeServer,
    /// The account to find at the other end; `None` once it was found there.
    sid: Option<String>,
}

impl Conn {
    /// Reads what is there, or waits for it. Giving up the wait loses nothing. `PermissionDenied` when
    /// the first bytes come from another account.
    pub(crate) async fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.pipe.read(buffer).await?;
        if read > 0
            && let Some(sid) = self.sid.take()
            && pipe_client_sid(self.pipe.as_handle()).ok() != Some(sid)
        {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(read)
    }
}
