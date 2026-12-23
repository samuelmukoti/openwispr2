//! BYO API keys in the OS credential store (Windows Credential Manager),
//! through `keyring` 4 with its default `v1` feature.
//!
//! Entries live under service [`SERVICE`] with the user names `openai` and
//! `anthropic`. Keys never go into settings, logs or error messages: errors
//! are built from keyring's `Display` output (which never contains the
//! secret), never from `Debug`, and nothing here logs a value.
//!
//! When the credential store can't be initialized, keyring returns
//! `NoDefaultStore` from `Entry::new`. That becomes [`SecretsError::NoStore`],
//! whose message the API Keys tab shows as is. [`store_status`] runs the same
//! check without touching an entry, for the startup log.

use std::fmt;
use std::str::FromStr;

use keyring::{Entry, Error as KeyringError};
use openwispr_core::ApiKeys;

/// Credential Manager service (target prefix) for every OpenWispr key.
pub const SERVICE: &str = "dev.openwispr.desktop";

/// A provider whose API key is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    OpenAi,
    Anthropic,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::OpenAi, Provider::Anthropic];

    /// The keyring user name, also the id the UI sends.
    pub fn user(self) -> &'static str {
        match self {
            Provider::OpenAi => "openai",
            Provider::Anthropic => "anthropic",
        }
    }
}

impl fmt::Display for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.user())
    }
}

impl FromStr for Provider {
    type Err = SecretsError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Provider::ALL
            .into_iter()
            .find(|p| p.user() == s)
            .ok_or_else(|| SecretsError::UnknownProvider(s.to_string()))
    }
}

/// Credential-store failures. Messages are user-facing (API Keys tab) and
/// never contain a key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SecretsError {
    /// keyring `NoDefaultStore`: no credential store could be initialized.
    #[error("The system credential store (Windows Credential Manager) isn't available, so API keys can't be saved or read: {0}")]
    NoStore(String),
    /// The store exists but refused access (locked, denied).
    #[error("Couldn't access the system credential store: {0}")]
    Access(String),
    #[error("Unknown API key provider \"{0}\".")]
    UnknownProvider(String),
    #[error("The API key is empty.")]
    EmptyKey,
    #[error("The API key couldn't be stored: {0}")]
    Invalid(String),
    #[error("Credential store error: {0}")]
    Store(String),
}

/// Maps a keyring error. Only `Display` output is used, and the variants that
/// carry secret bytes (`BadEncoding`, `BadDataFormat`) get fixed messages.
fn map_error(err: &KeyringError) -> SecretsError {
    match err {
        KeyringError::NoDefaultStore => SecretsError::NoStore(store_detail()),
        KeyringError::NoStorageAccess(_) => SecretsError::Access(err.to_string()),
        KeyringError::TooLong(..) | KeyringError::Invalid(..) => {
            SecretsError::Invalid(err.to_string())
        }
        KeyringError::BadEncoding(_) | KeyringError::BadDataFormat(..) => {
            SecretsError::Store("the stored key is unreadable; save it again".into())
        }
        KeyringError::Ambiguous(_) => {
            SecretsError::Store("more than one stored credential matches this key".into())
        }
        other => SecretsError::Store(other.to_string()),
    }
}

/// Why the store failed to initialize, for the `NoStore` message.
fn store_detail() -> String {
    match Entry::store_status() {
        Err(KeyringError::NoDefaultStore) | Ok(()) => "no credential store is registered".into(),
        Err(err) => err.to_string(),
    }
}

/// `Ok` when the platform credential store is usable. Initializes it on the
/// first call. Call at startup and log the error; the API Keys tab shows it.
pub fn store_status() -> Result<(), SecretsError> {
    Entry::store_status()
        .as_ref()
        .copied()
        .map_err(|err| SecretsError::NoStore(err.to_string()))
}

fn entry(service: &str, provider: Provider) -> Result<Entry, SecretsError> {
    Entry::new(service, provider.user()).map_err(|err| {
        let err = map_error(&err);
        tracing::error!(provider = %provider, error = %err, "couldn't open the credential entry");
        err
    })
}

fn log_failure(action: &str, provider: Provider, err: &SecretsError) {
    tracing::warn!(provider = %provider, error = %err, "couldn't {action} the API key");
}

fn set_in(service: &str, provider: Provider, key: &str) -> Result<(), SecretsError> {
    // Pasted keys often carry a trailing newline.
    let key = key.trim();
    if key.is_empty() {
        return Err(SecretsError::EmptyKey);
    }
    entry(service, provider)?
        .set_password(key)
        .map_err(|err| map_error(&err))
        .inspect_err(|err| log_failure("save", provider, err))
}

fn get_in(service: &str, provider: Provider) -> Result<Option<String>, SecretsError> {
    match entry(service, provider)?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(KeyringError::NoEntry) => Ok(None),
        Err(err) => {
            let err = map_error(&err);
            log_failure("read", provider, &err);
            Err(err)
        }
    }
}

fn delete_in(service: &str, provider: Provider) -> Result<(), SecretsError> {
    match entry(service, provider)?.delete_credential() {
        Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
        Err(err) => {
            let err = map_error(&err);
            log_failure("delete", provider, &err);
            Err(err)
        }
    }
}

/// Stores `key` (trimmed) for `provider`, replacing any previous key.
pub fn set(provider: Provider, key: &str) -> Result<(), SecretsError> {
    set_in(SERVICE, provider, key)
}

/// `true` when a key is stored. A missing entry (`NoEntry`) is `false`.
pub fn has(provider: Provider) -> Result<bool, SecretsError> {
    get(provider).map(|key| key.is_some())
}

/// The stored key, or `None` when none is set.
pub fn get(provider: Provider) -> Result<Option<String>, SecretsError> {
    get_in(SERVICE, provider)
}

/// Removes the key. Deleting a key that isn't set succeeds.
pub fn delete(provider: Provider) -> Result<(), SecretsError> {
    delete_in(SERVICE, provider)
}

/// Both keys for the provider factory. An unreadable key counts as unset (the
/// error is logged), so a broken entry can't stop local-only dictation.
pub fn load_api_keys() -> ApiKeys {
    let load = |provider| get(provider).ok().flatten();
    ApiKeys {
        openai: load(Provider::OpenAi),
        anthropic: load(Provider::Anthropic),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_use_the_documented_user_names() {
        assert_eq!(Provider::OpenAi.user(), "openai");
        assert_eq!(Provider::Anthropic.user(), "anthropic");
        for provider in Provider::ALL {
            assert_eq!(provider.user().parse::<Provider>(), Ok(provider));
        }
        assert_eq!(
            "gemini".parse::<Provider>(),
            Err(SecretsError::UnknownProvider("gemini".into()))
        );
    }

    #[test]
    fn errors_never_contain_the_secret() {
        let secret = "sk-test-0123456789";
        for err in [
            KeyringError::BadEncoding(secret.as_bytes().to_vec()),
            KeyringError::BadDataFormat(secret.as_bytes().to_vec(), "bad".into()),
        ] {
            let message = map_error(&err).to_string();
            assert!(!message.contains(secret), "{message}");
            assert!(!format!("{:?}", map_error(&err)).contains(secret));
        }
    }

    #[test]
    fn no_default_store_is_a_user_facing_no_store_error() {
        let err = map_error(&KeyringError::NoDefaultStore);
        assert!(matches!(err, SecretsError::NoStore(_)));
        assert!(err.to_string().contains("Credential Manager"));
    }

    #[test]
    fn keyring_errors_map_to_the_matching_variant() {
        assert!(matches!(
            map_error(&KeyringError::NoStorageAccess("locked".into())),
            SecretsError::Access(_)
        ));
        assert!(matches!(
            map_error(&KeyringError::TooLong("password".into(), 2560)),
            SecretsError::Invalid(_)
        ));
        assert!(matches!(
            map_error(&KeyringError::PlatformFailure("boom".into())),
            SecretsError::Store(_)
        ));
    }

    #[test]
    fn an_empty_key_is_rejected_before_the_store() {
        assert_eq!(
            set_in("dev.openwispr.desktop.test", Provider::OpenAi, " \n"),
            Err(SecretsError::EmptyKey)
        );
    }

    /// Round trip against the real Windows Credential Manager, under a test
    /// service so the user's keys are untouched.
    #[cfg(windows)]
    #[test]
    fn credential_manager_round_trip() {
        const TEST_SERVICE: &str = "dev.openwispr.desktop.test";
        let provider = Provider::Anthropic;
        store_status().unwrap();
        delete_in(TEST_SERVICE, provider).unwrap();
        assert_eq!(get_in(TEST_SERVICE, provider), Ok(None));
        set_in(TEST_SERVICE, provider, "sk-ant-test\n").unwrap();
        assert_eq!(
            get_in(TEST_SERVICE, provider),
            Ok(Some("sk-ant-test".into()))
        );
        delete_in(TEST_SERVICE, provider).unwrap();
        delete_in(TEST_SERVICE, provider).unwrap();
        assert_eq!(get_in(TEST_SERVICE, provider), Ok(None));
    }
}
