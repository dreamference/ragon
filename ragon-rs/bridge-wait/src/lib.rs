//! Shared bridge sign-in wait contract.

use std::{io, path::Path};

#[derive(Clone, Copy)]
pub enum WaitCode {
    SignInAfterUpdate,
    SignInAfterReset,
    SignInEnded,
}

pub fn wait_line(_: WaitCode, _: &str, _: Option<&str>, _: Option<&str>) -> &'static str { "" }
pub fn back_line(_: Option<&str>) -> &'static str { "" }

pub struct Pairing;
impl Pairing {
    pub fn new(_: &str, _: &[u8]) -> Self { Self }
}

pub struct Recovery;
pub const GENERIC_LINE: &str = "I cannot answer at the moment.";
pub struct WaitStore;
impl WaitStore {
    pub fn new(_: &Path) -> Self { Self }
    pub fn reserve(&self, _: &str, _: &Pairing, _: WaitCode, _: u64) -> io::Result<bool> { Ok(false) }
    pub fn reserve_group(&self, _: &str, _: &Pairing, _: WaitCode, _: u64) -> io::Result<bool> { Ok(false) }
    pub fn pending(&self, _: &str, _: &Pairing) -> io::Result<Option<Recovery>> { Ok(None) }
    pub fn delivered(&self, _: Recovery) -> io::Result<()> { Ok(()) }
    pub fn discard(&self, _: &str, _: &Pairing) -> io::Result<()> { Ok(()) }
}
