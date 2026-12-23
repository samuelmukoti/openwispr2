//! Typed errors for every port in the pipeline.
//!
//! Every variant's `Display` output is a short, user-facing message the UI can
//! show as is. Messages never contain API keys, transcripts or upstream
//! response bodies.

use thiserror::Error;

/// Speech-to-text failures (local whisper or cloud provider).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SttError {
    #[error("The speech-to-text API key was rejected. Check it in Settings → API Keys.")]
    Unauthorized,
    #[error("The speech-to-text provider is rate limiting requests. Try again in a moment.")]
    RateLimited,
    #[error("The speech-to-text provider had a server error (HTTP {status}). Try again later.")]
    Server { status: u16 },
    #[error("The speech-to-text request failed (HTTP {status}).")]
    Http { status: u16 },
    #[error("Couldn't reach the speech-to-text provider. Check your internet connection.")]
    Network(String),
    #[error("The speech-to-text request timed out.")]
    Timeout,
    #[error("Didn't catch that. No speech was detected.")]
    NoSpeech,
    #[error("No API key is set for the speech-to-text provider. Add one in Settings → API Keys.")]
    MissingApiKey,
    #[error("The speech model isn't downloaded yet. Download it in Settings → Transcription.")]
    ModelNotInstalled,
    #[error("The speech model is still loading. Try again in a moment.")]
    ModelLoading,
    #[error("The speech-to-text provider returned an unexpected response.")]
    InvalidResponse(String),
    #[error("Local transcription failed: {0}")]
    Engine(String),
}

impl From<reqwest::Error> for SttError {
    fn from(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            return SttError::Timeout;
        }
        if let Some(status) = err.status() {
            return SttError::from_status(status.as_u16());
        }
        if err.is_decode() {
            return SttError::InvalidResponse(err.without_url().to_string());
        }
        SttError::Network(err.without_url().to_string())
    }
}

impl SttError {
    /// Maps a non-success HTTP status to a typed error.
    pub fn from_status(status: u16) -> Self {
        match status {
            401 | 403 => SttError::Unauthorized,
            429 => SttError::RateLimited,
            500..=599 => SttError::Server { status },
            _ => SttError::Http { status },
        }
    }
}

/// LLM cleanup failures. Every one of them makes the pipeline fall back to the
/// rules-based text, so insertion is never blocked.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CleanupError {
    #[error("The cleanup response was cut off, so the rules-based text was used.")]
    Truncated,
    #[error("Cleanup timed out, so the rules-based text was used.")]
    Timeout,
    #[error("The cleanup API key was rejected. Check it in Settings → API Keys.")]
    Unauthorized,
    #[error("The cleanup provider is rate limiting requests, so the rules-based text was used.")]
    RateLimited,
    #[error("The cleanup request failed (HTTP {status}), so the rules-based text was used.")]
    Http { status: u16 },
    #[error("Couldn't reach the cleanup provider, so the rules-based text was used.")]
    Network(String),
    #[error("No API key is set for the cleanup provider. Add one in Settings → API Keys.")]
    MissingApiKey,
    #[error("The cleanup provider returned an empty response, so the rules-based text was used.")]
    EmptyResponse,
    #[error(
        "The cleanup provider returned an unexpected response, so the rules-based text was used."
    )]
    InvalidResponse(String),
    #[error("The cleaned-up text didn't look right, so the rules-based text was used.")]
    Rejected,
}

impl From<reqwest::Error> for CleanupError {
    fn from(err: reqwest::Error) -> Self {
        if err.is_timeout() {
            return CleanupError::Timeout;
        }
        if let Some(status) = err.status() {
            return CleanupError::from_status(status.as_u16());
        }
        if err.is_decode() {
            return CleanupError::InvalidResponse(err.without_url().to_string());
        }
        CleanupError::Network(err.without_url().to_string())
    }
}

impl CleanupError {
    /// Maps a non-success HTTP status to a typed error.
    pub fn from_status(status: u16) -> Self {
        match status {
            401 | 403 => CleanupError::Unauthorized,
            429 => CleanupError::RateLimited,
            _ => CleanupError::Http { status },
        }
    }
}

/// Text insertion failures (desktop paste/type adapters).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InsertError {
    /// Input injection was blocked, e.g. by UIPI when the target window is elevated.
    #[error("The target window is elevated or blocked input. The text is on the clipboard — press Ctrl+V.")]
    Blocked,
    #[error("Couldn't access the clipboard: {0}")]
    Clipboard(String),
    #[error("Couldn't send keystrokes: {0}")]
    Keyboard(String),
}

/// Microphone capture and audio conditioning failures.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AudioError {
    /// Also reported when Windows hides the microphones because access is off.
    #[error("No microphone was found. Connect one, and check that microphone access is allowed in Settings → Privacy & security → Microphone (ms-settings:privacy-microphone).")]
    NoDevice,
    #[error("The selected microphone \"{0}\" isn't available.")]
    DeviceNotFound(String),
    #[error("Microphone access is blocked. Allow it in Settings → Privacy & security → Microphone (ms-settings:privacy-microphone).")]
    PermissionDenied,
    /// Also reported for an all-zero buffer, which is what Windows delivers
    /// when microphone access is off.
    #[error("The microphone is in use by another app or returned no audio. Check that microphone access is allowed in Settings → Privacy & security → Microphone (ms-settings:privacy-microphone).")]
    DeviceBusy,
    #[error("The microphone was disconnected during recording.")]
    Disconnected,
    #[error("A recording is already in progress.")]
    AlreadyRecording,
    #[error("No recording is in progress.")]
    NotRecording,
    #[error("The microphone stream failed: {0}")]
    Stream(String),
    #[error("Audio conversion failed: {0}")]
    Resample(String),
}

/// Model manager failures (manifest lookup, download, verification).
#[derive(Debug, Error)]
pub enum ModelError {
    #[error("Unknown model \"{0}\".")]
    UnknownModel(String),
    #[error("The model \"{0}\" isn't downloaded.")]
    NotInstalled(String),
    /// The downloaded file's SHA-256 didn't match the manifest. The file has been deleted.
    #[error("The downloaded model \"{id}\" failed its integrity check and was deleted. Try downloading it again.")]
    Checksum {
        id: String,
        expected: String,
        actual: String,
    },
    #[error("The model download failed (HTTP {status}).")]
    Http { status: u16 },
    #[error("The model download failed. Check your internet connection.")]
    Network(String),
    #[error("Couldn't read the model manifest: {0}")]
    Manifest(String),
    #[error("Couldn't save the model file: {0}")]
    Io(#[from] std::io::Error),
}

impl From<reqwest::Error> for ModelError {
    fn from(err: reqwest::Error) -> Self {
        match err.status() {
            Some(status) => ModelError::Http {
                status: status.as_u16(),
            },
            None => ModelError::Network(err.without_url().to_string()),
        }
    }
}

/// Settings load/save/validation failures.
#[derive(Debug, Error)]
pub enum SettingsError {
    #[error("Couldn't read or write the settings file: {0}")]
    Io(#[from] std::io::Error),
    #[error("The settings file is corrupt: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("The settings file was written by a newer version of OpenWispr (version {0}).")]
    UnsupportedVersion(u32),
    #[error("Invalid setting: {0}")]
    Invalid(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stt_status_mapping() {
        assert_eq!(SttError::from_status(401), SttError::Unauthorized);
        assert_eq!(SttError::from_status(403), SttError::Unauthorized);
        assert_eq!(SttError::from_status(429), SttError::RateLimited);
        assert_eq!(SttError::from_status(503), SttError::Server { status: 503 });
        assert_eq!(SttError::from_status(400), SttError::Http { status: 400 });
    }

    #[test]
    fn cleanup_status_mapping() {
        assert_eq!(CleanupError::from_status(401), CleanupError::Unauthorized);
        assert_eq!(CleanupError::from_status(429), CleanupError::RateLimited);
        assert_eq!(
            CleanupError::from_status(500),
            CleanupError::Http { status: 500 }
        );
    }

    #[test]
    fn messages_are_user_facing() {
        assert!(SttError::Unauthorized.to_string().contains("API key"));
        assert!(SttError::NoSpeech
            .to_string()
            .starts_with("Didn't catch that"));
        assert!(InsertError::Blocked.to_string().contains("Ctrl+V"));
        let checksum = ModelError::Checksum {
            id: "base.en".into(),
            expected: "aa".into(),
            actual: "bb".into(),
        };
        assert!(checksum.to_string().contains("base.en"));
        assert!(!checksum.to_string().contains("aa"));
    }

    #[test]
    fn microphone_access_errors_link_privacy_settings() {
        for err in [
            AudioError::NoDevice,
            AudioError::DeviceBusy,
            AudioError::PermissionDenied,
        ] {
            assert!(
                err.to_string().contains("ms-settings:privacy-microphone"),
                "{err}"
            );
        }
    }

    #[test]
    fn network_details_are_not_displayed() {
        let err = SttError::Network("dns error for secret-host".into());
        assert!(!err.to_string().contains("secret-host"));
    }
}
