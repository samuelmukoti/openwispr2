//! Whisper model manager: the embedded manifest (`shared/models.json`),
//! install checks, verified downloads and deletion.
//!
//! - Downloads stream into `<file>.part` while hashing with SHA-256, so a
//!   multi-hundred-megabyte model is never buffered in memory.
//! - Only a file whose hash matches the manifest is renamed to its final name.
//!   On a mismatch (or any other failure) the `.part` file is deleted.
//! - The download URL comes from [`ModelInfo::url`], so callers (and tests)
//!   can point a `ModelInfo` at any server.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::error::ModelError;

const MANIFEST_JSON: &str = include_str!("../../../shared/models.json");

/// Suffix of the in-progress download file next to the final model file.
pub const PART_SUFFIX: &str = ".part";

/// Platform a model is recommended for (`recommendedFor` in the manifest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Desktop,
    Android,
}

/// One downloadable GGML model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    /// File name inside the models directory.
    pub file: String,
    pub url: String,
    pub size_bytes: u64,
    /// Lowercase hex SHA-256 of the complete file.
    pub sha256: String,
    /// ISO language codes, or `"*"` for multilingual models.
    pub languages: Vec<String>,
    pub recommended_for: Vec<Platform>,
}

impl ModelInfo {
    /// Final path of this model inside `dir`.
    pub fn path_in(&self, dir: &Path) -> PathBuf {
        dir.join(&self.file)
    }

    /// Path of the in-progress download inside `dir`.
    pub fn part_path_in(&self, dir: &Path) -> PathBuf {
        dir.join(format!("{}{PART_SUFFIX}", self.file))
    }

    /// `true` if the model file exists in `dir` and has the manifest size.
    pub fn is_installed_in(&self, dir: &Path) -> bool {
        std::fs::metadata(self.path_in(dir))
            .map(|meta| meta.is_file() && meta.len() == self.size_bytes)
            .unwrap_or(false)
    }

    /// Removes the model file and any leftover `.part` file from `dir`.
    /// Missing files are not an error.
    pub fn delete_from(&self, dir: &Path) -> Result<(), ModelError> {
        remove_if_exists(&self.path_in(dir))?;
        remove_if_exists(&self.part_path_in(dir))?;
        Ok(())
    }
}

/// The parsed `shared/models.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub models: Vec<ModelInfo>,
}

/// Parses a manifest document.
pub fn parse_manifest(json: &str) -> Result<Manifest, ModelError> {
    serde_json::from_str(json).map_err(|err| ModelError::Manifest(err.to_string()))
}

/// The manifest embedded at compile time.
pub fn manifest() -> &'static Manifest {
    static MANIFEST: OnceLock<Manifest> = OnceLock::new();
    // The embedded file is a compile-time constant covered by the
    // `embedded_manifest_is_valid` test, so a parse failure is a build bug.
    MANIFEST.get_or_init(|| {
        parse_manifest(MANIFEST_JSON).expect("shared/models.json embedded in the crate is invalid")
    })
}

/// Every model in the embedded manifest.
pub fn all_models() -> &'static [ModelInfo] {
    &manifest().models
}

/// Models recommended for `platform`, in manifest order.
pub fn models_for(platform: Platform) -> Vec<&'static ModelInfo> {
    all_models()
        .iter()
        .filter(|model| model.recommended_for.contains(&platform))
        .collect()
}

/// Looks up a model by ID in the embedded manifest.
pub fn find(id: &str) -> Result<&'static ModelInfo, ModelError> {
    all_models()
        .iter()
        .find(|model| model.id == id)
        .ok_or_else(|| ModelError::UnknownModel(id.to_string()))
}

/// `true` if the manifest model `id` exists in `dir` with the expected size.
/// Unknown IDs are never installed.
pub fn is_installed(dir: &Path, id: &str) -> bool {
    find(id).is_ok_and(|info| info.is_installed_in(dir))
}

/// Deletes the manifest model `id` (and any partial download) from `dir`.
pub fn delete(dir: &Path, id: &str) -> Result<(), ModelError> {
    find(id)?.delete_from(dir)
}

/// Downloads `info` into `dir` and verifies its SHA-256.
///
/// `progress(downloaded, total)` is called once before the first byte and
/// after every received chunk. `downloaded` never decreases and `total` stays
/// constant: the response's `Content-Length`, or the manifest size when the
/// server doesn't send one.
///
/// Returns the final model path. On a hash mismatch the partial file is
/// deleted and [`ModelError::Checksum`] is returned; on any other failure the
/// partial file is deleted too.
pub async fn download<F>(
    client: &reqwest::Client,
    info: &ModelInfo,
    dir: &Path,
    mut progress: F,
) -> Result<PathBuf, ModelError>
where
    F: FnMut(u64, u64),
{
    tokio::fs::create_dir_all(dir).await?;
    let part = info.part_path_in(dir);
    let dest = info.path_in(dir);

    let result = stream_to_part(client, info, &part, &mut progress).await;
    let actual = match result {
        Ok(actual) => actual,
        Err(err) => {
            discard(&part).await;
            return Err(err);
        }
    };

    if !actual.eq_ignore_ascii_case(&info.sha256) {
        discard(&part).await;
        tracing::warn!(model = %info.id, "model download failed SHA-256 verification");
        return Err(ModelError::Checksum {
            id: info.id.clone(),
            expected: info.sha256.clone(),
            actual,
        });
    }

    if let Err(err) = tokio::fs::rename(&part, &dest).await {
        discard(&part).await;
        return Err(err.into());
    }
    tracing::info!(model = %info.id, "model downloaded and verified");
    Ok(dest)
}

/// Streams the response body into `part`, returning its lowercase hex SHA-256.
async fn stream_to_part<F>(
    client: &reqwest::Client,
    info: &ModelInfo,
    part: &Path,
    progress: &mut F,
) -> Result<String, ModelError>
where
    F: FnMut(u64, u64),
{
    let response = client.get(&info.url).send().await?.error_for_status()?;
    let total = response.content_length().unwrap_or(info.size_bytes);

    let mut file = tokio::fs::File::create(part).await?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    progress(downloaded, total);

    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if chunk.is_empty() {
            continue;
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        downloaded += chunk.len() as u64;
        progress(downloaded, total);
    }

    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    Ok(to_hex(&hasher.finalize()))
}

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    to_hex(&Sha256::digest(bytes))
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing to a String cannot fail.
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

async fn discard(part: &Path) {
    if let Err(err) = tokio::fs::remove_file(part).await {
        if err.kind() != io::ErrorKind::NotFound {
            tracing::warn!(error = %err, "couldn't delete partial model download");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn payload(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 251) as u8).collect()
    }

    async fn serve(body: Vec<u8>) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models/test.bin"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body))
            .mount(&server)
            .await;
        server
    }

    fn info_for(server: &MockServer, body: &[u8], sha256: String) -> ModelInfo {
        ModelInfo {
            id: "test".into(),
            file: "ggml-test.bin".into(),
            url: format!("{}/models/test.bin", server.uri()),
            size_bytes: body.len() as u64,
            sha256,
            languages: vec!["en".into()],
            recommended_for: vec![Platform::Desktop],
        }
    }

    #[tokio::test]
    async fn hash_match_installs_model() {
        let body = payload(4096);
        let server = serve(body.clone()).await;
        let info = info_for(&server, &body, sha256_hex(&body));
        let dir = tempfile::tempdir().unwrap();

        assert!(!info.is_installed_in(dir.path()));
        let path = download(&reqwest::Client::new(), &info, dir.path(), |_, _| {})
            .await
            .unwrap();

        assert_eq!(path, dir.path().join("ggml-test.bin"));
        assert_eq!(std::fs::read(&path).unwrap(), body);
        assert!(info.is_installed_in(dir.path()));
        assert!(!info.part_path_in(dir.path()).exists());
    }

    #[tokio::test]
    async fn uppercase_manifest_hash_is_accepted() {
        let body = payload(100);
        let server = serve(body.clone()).await;
        let info = info_for(&server, &body, sha256_hex(&body).to_uppercase());
        let dir = tempfile::tempdir().unwrap();

        download(&reqwest::Client::new(), &info, dir.path(), |_, _| {})
            .await
            .unwrap();
        assert!(info.is_installed_in(dir.path()));
    }

    #[tokio::test]
    async fn hash_mismatch_removes_file_and_returns_checksum() {
        let body = payload(4096);
        let server = serve(body.clone()).await;
        let wrong = sha256_hex(b"something else");
        let info = info_for(&server, &body, wrong.clone());
        let dir = tempfile::tempdir().unwrap();

        let err = download(&reqwest::Client::new(), &info, dir.path(), |_, _| {})
            .await
            .unwrap_err();

        match err {
            ModelError::Checksum {
                id,
                expected,
                actual,
            } => {
                assert_eq!(id, "test");
                assert_eq!(expected, wrong);
                assert_eq!(actual, sha256_hex(&body));
            }
            other => panic!("expected Checksum, got {other:?}"),
        }
        assert!(!info.part_path_in(dir.path()).exists());
        assert!(!info.path_in(dir.path()).exists());
        assert!(!info.is_installed_in(dir.path()));
    }

    #[tokio::test]
    async fn progress_is_monotonic_and_reaches_total() {
        let body = payload(512 * 1024);
        let server = serve(body.clone()).await;
        let info = info_for(&server, &body, sha256_hex(&body));
        let dir = tempfile::tempdir().unwrap();

        let mut calls: Vec<(u64, u64)> = Vec::new();
        download(&reqwest::Client::new(), &info, dir.path(), |done, total| {
            calls.push((done, total))
        })
        .await
        .unwrap();

        let len = body.len() as u64;
        assert!(calls.len() >= 2, "expected several progress calls");
        assert_eq!(calls.first(), Some(&(0, len)));
        assert_eq!(calls.last(), Some(&(len, len)));
        for pair in calls.windows(2) {
            assert!(pair[1].0 >= pair[0].0, "progress went backwards: {pair:?}");
        }
        assert!(calls
            .iter()
            .all(|&(done, total)| total == len && done <= total));
    }

    #[tokio::test]
    async fn http_error_is_typed_and_leaves_no_files() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let body = payload(10);
        let info = info_for(&server, &body, sha256_hex(&body));
        let dir = tempfile::tempdir().unwrap();

        let err = download(&reqwest::Client::new(), &info, dir.path(), |_, _| {})
            .await
            .unwrap_err();
        assert!(matches!(err, ModelError::Http { status: 404 }), "{err:?}");
        assert!(!info.part_path_in(dir.path()).exists());
        assert!(!info.path_in(dir.path()).exists());
    }

    #[test]
    fn size_mismatch_is_not_installed_and_delete_removes_files() {
        let dir = tempfile::tempdir().unwrap();
        let info = ModelInfo {
            id: "test".into(),
            file: "ggml-test.bin".into(),
            url: "http://127.0.0.1:9/unused".into(),
            size_bytes: 5,
            sha256: sha256_hex(b"hello"),
            languages: vec!["en".into()],
            recommended_for: vec![Platform::Android],
        };

        std::fs::write(info.path_in(dir.path()), b"hell").unwrap();
        assert!(!info.is_installed_in(dir.path()));
        std::fs::write(info.path_in(dir.path()), b"hello").unwrap();
        assert!(info.is_installed_in(dir.path()));
        std::fs::write(info.part_path_in(dir.path()), b"he").unwrap();

        info.delete_from(dir.path()).unwrap();
        assert!(!info.path_in(dir.path()).exists());
        assert!(!info.part_path_in(dir.path()).exists());
        // Deleting again is a no-op.
        info.delete_from(dir.path()).unwrap();
    }

    #[test]
    fn embedded_manifest_is_valid() {
        let manifest = manifest();
        assert_eq!(manifest.version, 1);
        assert!(!manifest.models.is_empty());

        let mut ids = HashSet::new();
        for model in &manifest.models {
            assert!(ids.insert(model.id.as_str()), "duplicate id {}", model.id);
            assert_eq!(model.sha256.len(), 64, "{}", model.id);
            assert!(
                model.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
                "{}",
                model.id
            );
            assert!(model.size_bytes > 0, "{}", model.id);
            assert!(model.url.starts_with("https://"), "{}", model.id);
            assert!(!model.recommended_for.is_empty(), "{}", model.id);
        }
        // Settings defaults must exist in the manifest.
        assert!(find(crate::settings::DEFAULT_LOCAL_MODEL).is_ok());
        assert!(find("base.en-q5_1").is_ok());
    }

    #[test]
    fn models_for_filters_by_platform() {
        let desktop: Vec<&str> = models_for(Platform::Desktop)
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        let android: Vec<&str> = models_for(Platform::Android)
            .iter()
            .map(|m| m.id.as_str())
            .collect();

        for id in ["base.en", "base", "small"] {
            assert!(desktop.contains(&id), "desktop missing {id}");
        }
        for id in ["tiny.en-q5_1", "base.en-q5_1"] {
            assert!(android.contains(&id), "android missing {id}");
            assert!(!desktop.contains(&id));
        }
    }

    #[test]
    fn unknown_ids() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            find("nope"),
            Err(ModelError::UnknownModel(id)) if id == "nope"
        ));
        assert!(!is_installed(dir.path(), "nope"));
        assert!(matches!(
            delete(dir.path(), "nope"),
            Err(ModelError::UnknownModel(_))
        ));
        assert!(!is_installed(dir.path(), "base.en"));
        delete(dir.path(), "base.en").unwrap();
    }

    #[test]
    fn manifest_parse_errors_are_typed() {
        assert!(matches!(
            parse_manifest("{not json"),
            Err(ModelError::Manifest(_))
        ));
    }

    #[test]
    fn sha256_hex_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
