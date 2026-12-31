use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use dbus_secret_service::{EncryptionType, SecretService};
use keyring::Entry;
use thiserror::Error;

const SERVICE: &str = "zhyn-voice-ime";
const ENV_VAR: &str = "ZHYN_VOICE_API_KEY";

#[derive(Debug, Error)]
pub enum SecretError {
    #[error("no API key is stored in GNOME Keyring for credential {0:?}")]
    NotFound(String),
    #[error("GNOME Keyring error: {0}")]
    Keyring(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKeySource {
    Environment,
    Keyring,
    Missing,
}

/// Storage abstraction for API credentials. The production implementation uses
/// GNOME Keyring; tests and automation can supply an in-memory implementation
/// without touching the user's keyring.
pub trait CredentialStore {
    fn get(&self, credential: &str) -> Result<String, SecretError>;
    fn set(&self, credential: &str, secret: &str) -> Result<(), SecretError>;
    fn delete(&self, credential: &str) -> Result<(), SecretError>;
    fn list(&self) -> Result<Vec<String>, SecretError>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct KeyringStore;

impl CredentialStore for KeyringStore {
    fn get(&self, credential: &str) -> Result<String, SecretError> {
        let entry = entry(credential)?;
        match entry.get_password() {
            Ok(value) if !value.is_empty() => Ok(value),
            Ok(_) | Err(keyring::Error::NoEntry) => {
                Err(SecretError::NotFound(credential.to_string()))
            }
            Err(error) => Err(SecretError::Keyring(error.to_string())),
        }
    }

    fn set(&self, credential: &str, secret: &str) -> Result<(), SecretError> {
        if secret.trim().is_empty() {
            return Err(SecretError::Keyring(
                "refusing to store an empty API key".to_string(),
            ));
        }
        let entry = entry(credential)?;
        entry
            .set_password(secret)
            .map_err(|error| SecretError::Keyring(error.to_string()))
    }

    fn delete(&self, credential: &str) -> Result<(), SecretError> {
        let entry = entry(credential)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(SecretError::Keyring(error.to_string())),
        }
    }

    fn list(&self) -> Result<Vec<String>, SecretError> {
        let service = SecretService::connect_with_connection_timeout(
            EncryptionType::Plain,
            Duration::from_secs(5),
        )
        .map_err(|error| SecretError::Keyring(error.to_string()))?;
        let search = service
            .search_items(HashMap::from([("service", SERVICE)]))
            .map_err(|error| SecretError::Keyring(error.to_string()))?;
        let mut credentials = BTreeSet::new();
        for item in search.unlocked {
            let attributes = item
                .get_attributes()
                .map_err(|error| SecretError::Keyring(error.to_string()))?;
            if attributes.get("service").map(String::as_str) != Some(SERVICE) {
                continue;
            }
            if let Some(credential) = attributes.get("username") {
                if !credential.is_empty() {
                    credentials.insert(credential.clone());
                }
            }
        }
        Ok(credentials.into_iter().collect())
    }
}

fn entry(credential: &str) -> Result<Entry, SecretError> {
    Entry::new(SERVICE, credential).map_err(|error| SecretError::Keyring(error.to_string()))
}

fn environment_key() -> Option<String> {
    std::env::var_os(ENV_VAR).and_then(|value| {
        let value = value.to_str()?;
        (!value.is_empty()).then(|| value.to_string())
    })
}

pub fn environment_override() -> bool {
    environment_key().is_some()
}

/// Resolve the active API key. The environment override is checked first;
/// normal lookups use the supplied credential store.
pub fn api_key(store: &dyn CredentialStore, credential: &str) -> Result<String, SecretError> {
    if let Some(key) = environment_key() {
        return Ok(key);
    }
    store.get(credential)
}

pub fn api_key_source(store: &dyn CredentialStore, credential: &str) -> ApiKeySource {
    if environment_key().is_some() {
        return ApiKeySource::Environment;
    }
    match store.get(credential) {
        Ok(_) => ApiKeySource::Keyring,
        Err(_) => ApiKeySource::Missing,
    }
}

pub fn set_credential(
    store: &dyn CredentialStore,
    credential: &str,
    secret: &str,
) -> Result<(), SecretError> {
    if secret.trim().is_empty() {
        return Err(SecretError::Keyring(
            "refusing to store an empty API key".to_string(),
        ));
    }
    store.set(credential, secret)
}

pub fn delete_credential(store: &dyn CredentialStore, credential: &str) -> Result<(), SecretError> {
    store.delete(credential)
}

pub fn list_credentials(store: &dyn CredentialStore) -> Result<Vec<String>, SecretError> {
    store.list()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct MemoryStore {
        items: Mutex<HashMap<String, String>>,
    }

    impl CredentialStore for MemoryStore {
        fn get(&self, credential: &str) -> Result<String, SecretError> {
            self.items
                .lock()
                .unwrap()
                .get(credential)
                .cloned()
                .ok_or_else(|| SecretError::NotFound(credential.to_string()))
        }

        fn set(&self, credential: &str, secret: &str) -> Result<(), SecretError> {
            self.items
                .lock()
                .unwrap()
                .insert(credential.to_string(), secret.to_string());
            Ok(())
        }

        fn delete(&self, credential: &str) -> Result<(), SecretError> {
            self.items.lock().unwrap().remove(credential);
            Ok(())
        }

        fn list(&self) -> Result<Vec<String>, SecretError> {
            Ok(self.items.lock().unwrap().keys().cloned().collect())
        }
    }

    #[test]
    fn credentials_can_be_added_reused_and_deleted() {
        let store = MemoryStore::default();
        set_credential(&store, "shared", "secret-value").unwrap();
        set_credential(&store, "another", "secret-value").unwrap();
        assert_eq!(store.get("shared").unwrap(), "secret-value");
        assert_eq!(store.get("another").unwrap(), "secret-value");
        let mut names = list_credentials(&store).unwrap();
        names.sort();
        assert_eq!(names, ["another", "shared"]);

        delete_credential(&store, "shared").unwrap();
        assert!(matches!(store.get("shared"), Err(SecretError::NotFound(_))));
        assert_eq!(store.get("another").unwrap(), "secret-value");
    }

    #[test]
    fn empty_secrets_are_rejected() {
        let store = MemoryStore::default();
        assert!(set_credential(&store, "empty", "   ").is_err());
    }
}
