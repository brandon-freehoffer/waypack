//! API keys. They live in the system's credential store or in environment
//! variables, never in a project or in the settings file.

use crate::settings::Provider;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    Saved,
    Environment,
    Missing,
}

/// Whether this system has a credential store Waypack can write to.
pub const CAN_SAVE: bool = cfg!(any(windows, target_os = "macos"));

/// The key to use, preferring one saved in the app.
pub fn find(provider: &Provider) -> (KeySource, Option<String>) {
    if let Some(key) = store::get(&provider.id) {
        return (KeySource::Saved, Some(key));
    }
    let from_env = Some(&provider.key_env)
        .filter(|name| !name.is_empty())
        .and_then(|name| std::env::var(name).ok())
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty());
    match from_env {
        Some(key) => (KeySource::Environment, Some(key)),
        None => (KeySource::Missing, None),
    }
}

pub fn save(provider_id: &str, key: &str) -> Result<(), String> {
    store::set(provider_id, key)
}

pub fn delete(provider_id: &str) -> Result<(), String> {
    store::delete(provider_id)
}

#[cfg(any(windows, target_os = "macos"))]
mod store {
    use keyring::{Entry, Error};

    fn entry(id: &str) -> Result<Entry, Error> {
        Entry::new("Waypack", id)
    }

    pub fn get(id: &str) -> Option<String> {
        entry(id).ok()?.get_password().ok()
    }

    pub fn set(id: &str, key: &str) -> Result<(), String> {
        entry(id)
            .and_then(|e| e.set_password(key))
            .map_err(|e| format!("Could not save the key: {e}"))
    }

    pub fn delete(id: &str) -> Result<(), String> {
        match entry(id).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("Could not remove the key: {e}")),
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod store {
    const UNSUPPORTED: &str = "On this system, set the key as an environment variable.";

    pub fn get(_id: &str) -> Option<String> {
        None
    }

    pub fn set(_id: &str, _key: &str) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }

    pub fn delete(_id: &str) -> Result<(), String> {
        Ok(())
    }
}
