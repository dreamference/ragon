//! What a Windows node needs of its PC, for `ragon server setup` (`host_setup.rs`): the graphics memory
//! and the page file for the Advisor ([`crate::memory_setup`]).
//!
//! It compiles everywhere: [`this_pc`] alone needs Windows, and a test and a readings file put their own
//! computer in its place.

use crate::host_setup::{Node, Row, Setting};
use crate::json::Value;
use crate::memory_setup::{Computer, FromFile, Readings};

pub struct WindowsNode<M> {
    pub memory: M,
    pub administrator: bool,
}

impl<M: Computer> Node for WindowsNode<M> {
    fn look(&mut self) -> Vec<Setting> {
        Vec::new()
    }

    fn read(&mut self, _: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn write(&mut self, id: &str, _: &str) -> Result<(), String> {
        Err(format!("{id} is not a setting of a Windows node"))
    }

    fn record(&mut self) -> Result<Vec<Row>, String> {
        Ok(Vec::new())
    }

    fn keep(&mut self, _: &[Row]) -> Result<(), String> {
        Ok(())
    }

    fn no_rights(&mut self) -> Option<String> {
        (!self.administrator).then(|| "this needs administrator rights: open PowerShell with Run as administrator".into())
    }

    fn memory(&mut self) -> Option<&mut dyn Computer> {
        Some(&mut self.memory)
    }

    fn command(&self) -> String {
        "`ragon server setup` in PowerShell as administrator".into()
    }
}

/// A PC described by a file: `memory` holds the readings of `server memory --plan --readings`.
pub fn from_file(all: &Value) -> Result<impl Node + use<>, String> {
    let memory = Readings::of(all.get("memory").ok_or("the file has no memory")?);
    Ok(WindowsNode { administrator: memory.administrator == Some(true), memory: FromFile(memory) })
}

#[cfg(windows)]
pub fn this_pc() -> impl Node {
    WindowsNode { memory: crate::memory_setup_windows::ThisPc, administrator: crate::memory_setup_windows::administrator() == Some(true) }
}
