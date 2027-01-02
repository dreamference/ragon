//! The launcher's defaults for a `config.toml` that it may not write (tracker #6506). Codex's config loader
//! includes this file (codex-patches/0120) and adds them to the layer of that file, so they weigh what the
//! same lines in the file would: a profile, a trusted project and the command line win over them. They hold
//! for this process only.

use std::sync::{PoisonError, RwLock};
use toml::{Table, Value};

static DEFAULTS: RwLock<Option<Table>> = RwLock::new(None);

/// Keeps `defaults` for every later load of the user's `config.toml`, in place of those kept before.
pub fn set(defaults: Table) {
    *DEFAULTS.write().unwrap_or_else(PoisonError::into_inner) = Some(defaults);
}

/// Adds the kept defaults to `config`, the content of the user's `config.toml`.
pub fn fill(config: &mut Value) {
    if let (Some(defaults), Value::Table(config)) = (&*DEFAULTS.read().unwrap_or_else(PoisonError::into_inner), config) {
        add_absent(config, defaults);
    }
}

/// Adds what `defaults` has and `config` does not name. What `config` names is never changed.
pub fn add_absent(config: &mut Table, defaults: &Table) {
    for (key, default) in defaults {
        match (config.get_mut(key), default) {
            (None, _) => {
                config.insert(key.clone(), default.clone());
            }
            (Some(Value::Table(config)), Value::Table(default)) => add_absent(config, default),
            (Some(_), _) => {}
        }
    }
}
