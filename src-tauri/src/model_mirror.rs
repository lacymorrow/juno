//! Juno's own copy of the two speech models, for networks that block Hugging
//! Face and for a pinned revision Hugging Face no longer serves.
//!
//! The files are assets on the `models-v1` GitHub release, byte for byte what
//! Hugging Face serves at the revisions named below. Hugging Face is always
//! asked first; this is used once `model_host` has settled on `Blocked`, and
//! for the dictation model also when the download fails for good (a 404).
//! Every file is checked against its SHA-256 before anything loads it.
//!
//! Only the default dictation model and Juno's voice are here. Changing a file
//! means a new release tag, never replacing an asset: installed copies of Juno
//! know the checksums they shipped with.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tracing::{info, warn};

use crate::commands::model_download::{
    fetch_resumable, looks_like_a_web_page, FetchError, FetchTarget, RetryPolicy,
};
use crate::commands::stt_models::PARAKEET_ID;

const BASE_URL: &str = "https://github.com/lacymorrow/juno/releases/download/models-v1";

/// One mirrored file.
#[derive(Debug, Clone, Copy)]
pub struct MirrorFile {
    /// Where it belongs inside the model's directory.
    pub path: &'static str,
    /// Its name on the release. GitHub assets have no folders.
    asset: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

impl MirrorFile {
    pub fn url(&self) -> String {
        format!("{BASE_URL}/{}", self.asset)
    }
}

/// `istupakov/parakeet-tdt-0.6b-v2-onnx` at `0bbb45a3`. CC BY 4.0, NVIDIA.
const PARAKEET_TDT: &[MirrorFile] = &[
    MirrorFile {
        path: "encoder-model.int8.onnx",
        asset: "parakeet-tdt-0.6b-v2-encoder.int8.onnx",
        bytes: 652_184_014,
        sha256: "3e0581fda6ab843888b51e56d7ee78b6d5bc3237ec113af1f732d1d5286aa155",
    },
    MirrorFile {
        path: "decoder_joint-model.int8.onnx",
        asset: "parakeet-tdt-0.6b-v2-decoder_joint.int8.onnx",
        bytes: 8_998_286,
        sha256: "a449f49acd68979d418651dd2dcb737cc0f1bf0225e009e29ee326354edbf7d3",
    },
    MirrorFile {
        path: "vocab.txt",
        asset: "parakeet-tdt-0.6b-v2-vocab.txt",
        bytes: 9_384,
        sha256: "ec182b70dd42113aff6c5372c75cac58c952443eb22322f57bbd7f53977d497d",
    },
];

/// `hexgrad/Kokoro-82M` at `f3ff3571`. Apache 2.0.
///
/// The weights come last: `kokoro_model_on_disk` reads that one file as "the
/// voice is here", so it must not land before the rest.
pub const KOKORO: &[MirrorFile] = &[
    MirrorFile {
        path: "config.json",
        asset: "kokoro-82m-config.json",
        bytes: 2_351,
        sha256: "5abb01e2403b072bf03d04fde160443e209d7a0dad49a423be15196b9b43c17f",
    },
    MirrorFile {
        path: "voices/af_heart.pt",
        asset: "kokoro-82m-voice-af_heart.pt",
        bytes: 523_425,
        sha256: "0ab5709b8ffab19bfd849cd11d98f75b60af7733253ad0d67b12382a102cb4ff",
    },
    MirrorFile {
        path: "kokoro-v1_0.pth",
        asset: "kokoro-82m-v1_0.pth",
        bytes: 327_212_226,
        sha256: "496dba118d1a58f5f3db2efc88dbdc216e0483fc89fe6e47ee1f2c53f18ad1e4",
    },
];

/// The mirrored files for a dictation model, if it is mirrored.
pub fn dictation_model(id: &str) -> Option<&'static [MirrorFile]> {
    (id == PARAKEET_ID).then_some(PARAKEET_TDT)
}

/// Whether this network lets the mirror through. One byte of a real asset, so
/// a network that allows github.com but blocks its file host is caught here
/// and not after fifteen minutes of retries.
pub async fn answers() -> bool {
    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
    {
        Ok(client) => client,
        Err(e) => {
            warn!("[ModelMirror] Could not build the probe client: {}", e);
            return false;
        }
    };
    let request = client
        .get(format!("{BASE_URL}/kokoro-82m-config.json"))
        .header(reqwest::header::RANGE, "bytes=0-0");
    match request.send().await {
        Ok(response) => {
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok());
            let ok = response.status().is_success() && !looks_like_a_web_page(content_type);
            info!(
                "[ModelMirror] The mirror answered {}: {}",
                response.status(),
                if ok { "usable" } else { "not usable" }
            );
            ok
        }
        Err(e) => {
            info!("[ModelMirror] The mirror did not answer: {}", e);
            false
        }
    }
}

fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Check a finished download. A file that does not match is removed, so it is
/// never resumed from or loaded.
pub async fn verify(path: &Path, sha256: &'static str) -> Result<(), FetchError> {
    let path: PathBuf = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let found = sha256_of(&path)
            .map_err(|e| FetchError::Permanent(format!("read {}: {}", path.display(), e)))?;
        if found == sha256 {
            return Ok(());
        }
        let _ = std::fs::remove_file(&path);
        Err(FetchError::Permanent(format!(
            "{} does not match its checksum (got {})",
            path.display(),
            found
        )))
    })
    .await
    .map_err(|e| FetchError::Permanent(format!("checksum task: {}", e)))?
}

/// Whether every file is in `dir` at its full size.
pub fn complete(files: &[MirrorFile], dir: &Path) -> bool {
    files.iter().all(|file| is_whole(file, dir))
}

fn is_whole(file: &MirrorFile, dir: &Path) -> bool {
    std::fs::metadata(dir.join(file.path)).is_ok_and(|m| m.is_file() && m.len() == file.bytes)
}

/// Download whatever is missing from `dir`. Each file appears under its real
/// name only once it is complete and checked; an interrupted one resumes.
pub async fn fetch_into(files: &[MirrorFile], dir: &Path) -> Result<(), FetchError> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| FetchError::Permanent(format!("HTTP client: {}", e)))?;
    let partial_dir = dir.join(".juno-partial");
    tokio::fs::create_dir_all(&partial_dir)
        .await
        .map_err(|e| FetchError::Permanent(format!("create download directory: {}", e)))?;

    for file in files {
        if is_whole(file, dir) {
            continue;
        }
        let partial = partial_dir.join(file.asset);
        let validator = partial_dir.join(format!("{}.validator", file.asset));
        let url = file.url();
        let target = FetchTarget {
            url: &url,
            path: &partial,
            expected_bytes: Some(file.bytes),
            min_bytes: None,
            validator_path: &validator,
        };
        let never = AtomicBool::new(false);
        fetch_resumable(&client, &target, &RetryPolicy::MODELS, &never, &mut |_| {}).await?;
        verify(&partial, file.sha256).await?;

        let dest = dir.join(file.path);
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| FetchError::Permanent(format!("create {}: {}", file.path, e)))?;
        }
        tokio::fs::rename(&partial, &dest)
            .await
            .map_err(|e| FetchError::Permanent(format!("move {} into place: {}", file.path, e)))?;
    }
    let _ = tokio::fs::remove_dir_all(&partial_dir).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri_plugin_voice_transcription::parakeet_model::ParakeetVariant;

    #[test]
    fn the_dictation_mirror_is_the_file_set_the_engine_loads() {
        let mirrored = dictation_model(PARAKEET_ID).expect("the default model is mirrored");
        let wanted = ParakeetVariant::Tdt.files();
        assert_eq!(mirrored.len(), wanted.len());
        for file in wanted {
            let copy = mirrored
                .iter()
                .find(|m| m.path == file.name)
                .unwrap_or_else(|| panic!("{} is not mirrored", file.name));
            assert_eq!(copy.bytes, file.bytes, "{}", file.name);
        }
        assert!(dictation_model("large-v3").is_none());
    }

    #[test]
    fn asset_names_are_flat_and_unique_and_checksums_are_whole() {
        let mut names: Vec<_> = PARAKEET_TDT
            .iter()
            .chain(KOKORO)
            .inspect(|f| {
                assert!(!f.asset.contains('/'), "{}", f.asset);
                assert_eq!(f.sha256.len(), 64, "{}", f.asset);
            })
            .map(|f| f.asset)
            .collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count);
    }

    #[test]
    fn the_voice_weights_land_last() {
        assert_eq!(KOKORO.last().map(|f| f.path), Some("kokoro-v1_0.pth"));
    }

    #[tokio::test]
    async fn a_file_that_fails_its_checksum_is_removed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("model");
        std::fs::write(&path, b"abc").expect("write");
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(verify(&path, abc).await, Ok(()));
        assert!(path.exists());

        std::fs::write(&path, b"abd").expect("write");
        assert!(matches!(
            verify(&path, abc).await,
            Err(FetchError::Permanent(_))
        ));
        assert!(!path.exists());
    }
}
