//! The real [`Machine`] for a test that no administrator runs, in `mac_rollback.rs` and `windows_rollback.rs`.

use ragon_update_rollback::machine::Machine;
use ragon_update_rollback::*;
use std::collections::BTreeMap;
use std::path::Path;

/// The machine of a test that is not run by root: the fence and the restart are only written down.
pub struct NotRoot<'a> {
    machine: Machine<'a>,
    /// Another name is another start of the machine.
    pub boot: &'static str,
    closed: bool,
    /// What a writer does after the first look at the old paths and before they are copied.
    pub writer: Option<Box<dyn Fn()>>,
    /// What it does after the copy and before the copy is compared.
    pub writer_after: Option<Box<dyn Fn()>>,
}

impl<'a> NotRoot<'a> {
    pub fn new(machine: Machine<'a>) -> Self {
        Self {
            machine,
            boot: "before",
            closed: false,
            writer: None,
            writer_after: None,
        }
    }
}

impl Host for NotRoot<'_> {
    fn trusted(&self, path: &Path) -> Result<()> {
        self.machine.trusted(path)
    }
    fn can_set_up(&self) -> Result<()> {
        // It refuses there whatever is installed, and the rest of the set-up is the same.
        if cfg!(target_os = "linux") {
            return Ok(());
        }
        self.machine.can_set_up()
    }
    fn fence(&mut self, _layout: &Layout, on: bool) -> Result<()> {
        self.closed = on;
        Ok(())
    }
    fn fenced(&self, _layout: &Layout) -> Result<()> {
        self.closed.then_some(()).ok_or("open".into())
    }
    fn boot(&self) -> Result<String> {
        Ok(self.boot.into())
    }
    fn one_version(&self, folder: &Path, version: &str) -> Result<()> {
        if let Some(writes) = &self.writer_after {
            writes();
        }
        self.machine.one_version(folder, version)
    }
    fn start_old(&mut self) -> Result<()> {
        self.machine.start_old()
    }
    fn elapsed_ms(&self) -> Option<u64> {
        self.machine.elapsed_ms()
    }
    fn free_space(&self, path: &Path) -> std::io::Result<(String, u64)> {
        if let Some(writes) = &self.writer {
            writes();
        }
        self.machine.free_space(path)
    }
    fn services(&self) -> Vec<String> {
        self.machine.services()
    }
    fn model_loads(&self, launch: &Launch) -> bool {
        self.machine.model_loads(launch)
    }
    fn needs_administrator(&self) -> bool {
        self.machine.needs_administrator()
    }
    fn guards(&self) -> Result<()> {
        self.machine.guards()
    }
    fn prepare_rescue(&mut self, layout: &Layout) -> Result<()> {
        // It closes the folders to everybody who is no administrator, on Windows to this test as well.
        if cfg!(windows) {
            std::fs::create_dir_all(&layout.state).map_err(|error| error.to_string())?;
            let place =
                serde_json::to_vec(self.machine.place).map_err(|error| error.to_string())?;
            return atomic_write(&layout.state.join("place.json"), &place)
                .map_err(|error| error.to_string());
        }
        self.machine.prepare_rescue(layout)
    }
    #[cfg(windows)]
    fn open_firewall(&mut self, from: Option<&Path>, to: &Path) -> Result<()> {
        self.machine.open_firewall(from, to)
    }
    #[cfg(windows)]
    fn close_firewall(&mut self, gone: &[std::path::PathBuf], to: Option<&Path>) -> Result<()> {
        self.machine.close_firewall(gone, to)
    }
    fn replace_rescue(&mut self, folder: &Path) -> Result<()> {
        self.machine.replace_rescue(folder)
    }
    fn guard_starts(&mut self, on: bool) -> Result<()> {
        self.machine.guard_starts(on)
    }
    fn now(&self) -> Option<u64> {
        self.machine.now()
    }
    fn image_present(&self, id: &str) -> bool {
        self.machine.image_present(id)
    }
    fn stores(&self) -> Result<BTreeMap<String, Vec<String>>> {
        self.machine.stores()
    }
    fn busy(&self) -> Result<()> {
        self.machine.busy()
    }
    fn hold(&mut self) -> Result<()> {
        self.machine.hold()
    }
    fn stop(&mut self) -> Result<()> {
        self.machine.stop()
    }
    fn start(&mut self, folder: &Path, launch: &Launch) -> Result<()> {
        self.machine.start(folder, launch)
    }
    fn healthy(&mut self) -> bool {
        self.machine.healthy()
    }
    fn open(&mut self) {
        self.machine.open();
    }
    fn alert(&mut self, message: &str) {
        self.machine.alert(message);
    }
}

/// A release with the programs that are at the old paths of `machine` now, handed over as the launcher does.
/// Never freed, so that a [`Machine`] of any lifetime can have it.
fn installed_release<'a>(
    machine: &Machine<'_>,
    version: &str,
) -> &'a dyn Fn() -> Result<&'a Release> {
    let mut release = Release::new(version);
    for old in machine.place.layout(machine.folders).old {
        release.add_folder(&old.name, &old.path).unwrap();
    }
    let release: &'a Release = Box::leak(Box::new(release));
    Box::leak(Box::new(move || Ok(release)))
}

/// `machine` for a set-up by somebody who cannot close the old paths.
pub fn with_release<'a>(machine: Machine<'a>, version: &str) -> Machine<'a> {
    Machine {
        can_close: |_| Ok(()),
        release: installed_release(&machine, version),
        ..machine
    }
}
