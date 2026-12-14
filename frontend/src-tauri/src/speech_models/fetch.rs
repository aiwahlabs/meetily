//! Pinned model downloads: every file comes from a Hugging Face commit and is checked
//! against a hard-coded size and SHA-256 before it is moved into place.

use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Duration;
use tokio::fs;
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy)]
pub struct PinnedFile {
    /// Local file name inside the model directory.
    pub name: &'static str,
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// Written once the 8-bit fix has been applied to every model in the folder.
pub const PATCHED_MARKER: &str = ".u8-patched";

pub fn total_bytes(files: &[PinnedFile]) -> u64 {
    files.iter().map(|f| f.size).sum()
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelStatus {
    pub installed: bool,
    pub bytes_on_disk: u64,
    pub total_bytes: u64,
    /// Local file names that are absent or have the wrong size.
    pub missing: Vec<String>,
}

/// Cheap check (existence + exact size). Hashes are verified at download time.
pub fn status(dir: &Path, files: &[PinnedFile]) -> ModelStatus {
    let mut bytes_on_disk = 0u64;
    let mut missing = Vec::new();
    for f in files {
        match std::fs::metadata(dir.join(f.name)) {
            Ok(m) if m.len() == f.size => bytes_on_disk += m.len(),
            Ok(m) => {
                bytes_on_disk += m.len();
                missing.push(f.name.to_string());
            }
            Err(_) => missing.push(f.name.to_string()),
        }
        if let Ok(m) = std::fs::metadata(dir.join(format!("{}.part", f.name))) {
            bytes_on_disk += m.len();
        }
    }
    ModelStatus {
        installed: missing.is_empty(),
        bytes_on_disk,
        total_bytes: total_bytes(files),
        missing,
    }
}

pub fn delete(dir: &Path) -> Result<()> {
    if dir.exists() {
        std::fs::remove_dir_all(dir)
            .map_err(|e| anyhow!("Failed to delete {}: {}", dir.display(), e))?;
    }
    Ok(())
}

/// Apply the 8-bit fix to `models` (file names in `dir`) once; later calls return at once.
pub fn ensure_patched(dir: &Path, models: &[&str]) -> Result<()> {
    let marker = dir.join(PATCHED_MARKER);
    if marker.exists() {
        return Ok(());
    }
    for m in models {
        let n = super::u8patch::patch(&dir.join(m))?;
        log::info!("8-bit fix: {} tensors updated in {}", n, m);
    }
    std::fs::write(&marker, b"1")?;
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)
        .map_err(|e| anyhow!("Failed to open {}: {}", path.display(), e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect())
}

#[derive(Debug, thiserror::Error)]
#[error("Download cancelled by user")]
pub struct DownloadCancelled;

pub fn is_download_cancelled(error: &anyhow::Error) -> bool {
    error.downcast_ref::<DownloadCancelled>().is_some()
}

/// Download every missing file into `dir`, then apply the 8-bit fix to `patch_models`.
///
/// `progress(downloaded, total)` gets cumulative bytes. Each file goes to `<name>.part`
/// (resumed with a Range request), is hash-checked, then renamed. Cancelling keeps
/// partial files so a retry resumes.
pub async fn download(
    dir: &Path,
    files: &'static [PinnedFile],
    patch_models: &'static [&'static str],
    cancel: &CancellationToken,
    progress: impl Fn(u64, u64),
) -> Result<()> {
    fs::create_dir_all(dir)
        .await
        .map_err(|e| anyhow!("Failed to create model directory: {}", e))?;
    let client = reqwest::Client::builder()
        .user_agent(concat!("AiwahMinutes/", env!("CARGO_PKG_VERSION")))
        .tcp_nodelay(true)
        .connect_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| anyhow!("Failed to create HTTP client: {}", e))?;

    let total = total_bytes(files);
    let mut done = 0u64;
    progress(0, total);

    for f in files {
        if cancel.is_cancelled() {
            return Err(DownloadCancelled.into());
        }
        let final_path = dir.join(f.name);
        if let Ok(m) = fs::metadata(&final_path).await {
            if m.len() == f.size {
                done += f.size;
                progress(done, total);
                continue;
            }
        }
        // A model file is re-downloaded: its fix must be applied again.
        let _ = fs::remove_file(dir.join(PATCHED_MARKER)).await;
        let part_path = dir.join(format!("{}.part", f.name));
        download_one(&client, f, &part_path, cancel, |n| progress(done + n, total)).await?;

        let part_for_hash = part_path.clone();
        let got = tokio::task::spawn_blocking(move || sha256_file(&part_for_hash))
            .await
            .map_err(|e| anyhow!("Hash task failed: {}", e))??;
        if got != f.sha256 {
            let _ = fs::remove_file(&part_path).await;
            return Err(anyhow!(
                "Checksum mismatch for {} (the file was discarded; try again)",
                f.name
            ));
        }
        fs::rename(&part_path, &final_path)
            .await
            .map_err(|e| anyhow!("Failed to finalize {}: {}", f.name, e))?;
        done += f.size;
        progress(done, total);
    }

    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || ensure_patched(&dir, patch_models))
        .await
        .map_err(|e| anyhow!("Patch task failed: {}", e))??;
    Ok(())
}

async fn download_one(
    client: &reqwest::Client,
    f: &PinnedFile,
    part_path: &Path,
    cancel: &CancellationToken,
    on_bytes: impl Fn(u64),
) -> Result<()> {
    let mut have = match fs::metadata(part_path).await {
        Ok(m) if m.len() <= f.size => m.len(),
        _ => 0,
    };
    if have == f.size {
        on_bytes(have);
        return Ok(());
    }

    let mut request = client.get(f.url);
    if have > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={have}-"));
    }
    let response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(DownloadCancelled.into()),
        r = request.send() => r.map_err(|e| anyhow!("Failed to start download of {}: {}", f.name, e))?,
    };
    let append = match response.status() {
        reqwest::StatusCode::PARTIAL_CONTENT if have > 0 => true,
        reqwest::StatusCode::OK => {
            have = 0;
            false
        }
        s => return Err(anyhow!("Download of {} failed with status {}", f.name, s)),
    };
    if let Some(len) = response.content_length() {
        if have + len != f.size {
            return Err(anyhow!(
                "{} has unexpected size {} (expected {})",
                f.name,
                have + len,
                f.size
            ));
        }
    }

    let file = if append {
        fs::OpenOptions::new().append(true).open(part_path).await
    } else {
        fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(part_path)
            .await
    }
    .map_err(|e| anyhow!("Failed to open {}: {}", part_path.display(), e))?;
    let mut writer = BufWriter::with_capacity(8 * 1024 * 1024, file);
    let mut stream = response.bytes_stream();
    let mut written = have;
    let mut last_report = std::time::Instant::now();

    loop {
        let next = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = writer.flush().await;
                return Err(DownloadCancelled.into());
            }
            c = timeout(Duration::from_secs(30), stream.next()) => c,
        };
        let chunk = match next {
            Err(_) => {
                let _ = writer.flush().await;
                return Err(anyhow!("Download timeout for {}: no data for 30 seconds", f.name));
            }
            Ok(None) => break,
            Ok(Some(Err(e))) => {
                let _ = writer.flush().await;
                return Err(anyhow!("Download of {} interrupted: {}", f.name, e));
            }
            Ok(Some(Ok(c))) => c,
        };
        written += chunk.len() as u64;
        if written > f.size {
            let _ = writer.flush().await;
            return Err(anyhow!("{} is larger than expected", f.name));
        }
        writer
            .write_all(&chunk)
            .await
            .map_err(|e| anyhow!("Failed to write {}: {}", f.name, e))?;
        if last_report.elapsed() >= Duration::from_millis(250) {
            on_bytes(written);
            last_report = std::time::Instant::now();
        }
    }
    writer.flush().await?;
    drop(writer);
    on_bytes(written);
    if written != f.size {
        return Err(anyhow!("{} ended early ({} of {} bytes)", f.name, written, f.size));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILES: &[PinnedFile] = &[PinnedFile {
        name: "a.bin",
        url: "https://huggingface.co/x/y/resolve/0123456789012345678901234567890123456789/a.bin",
        size: 3,
        sha256: "0000000000000000000000000000000000000000000000000000000000000000",
    }];

    #[test]
    fn status_reports_missing_and_exact_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let s = status(dir.path(), FILES);
        assert!(!s.installed);
        assert_eq!(s.missing, vec!["a.bin".to_string()]);
        std::fs::write(dir.path().join("a.bin"), b"x").unwrap();
        assert!(!status(dir.path(), FILES).installed);
        std::fs::write(dir.path().join("a.bin"), b"xyz").unwrap();
        assert!(status(dir.path(), FILES).installed);
    }

    #[test]
    fn delete_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("m");
        std::fs::create_dir_all(&sub).unwrap();
        delete(&sub).unwrap();
        delete(&sub).unwrap();
        assert!(!sub.exists());
    }
}
