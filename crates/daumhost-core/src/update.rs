use crate::error::{CoreError, CoreResult};
use crate::workspace::{safe_rel, same_path};
use base64::Engine;
use ed25519_dalek::{pkcs8::DecodePublicKey, Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const DEFAULT_GITHUB_API: &str = "https://api.github.com";
pub const DEFAULT_GITHUB_REPO: &str = "daum110715/daumhost";
pub const RELEASE_FILE: &str = "release.json";
pub const RELEASE_PUBLIC_KEY: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAZIbkSxZl+TY3+xmBjhvyG0+1uOZ8R/8ePeMRd/56ZgY=\n-----END PUBLIC KEY-----\n";

/// Returns the compile-time injected Ed25519 release public key (`DAUMHOST_RELEASE_PUBLIC_KEY`),
/// falling back to the built-in `RELEASE_PUBLIC_KEY`.
pub fn default_release_public_key() -> &'static str {
    match option_env!("DAUMHOST_RELEASE_PUBLIC_KEY") {
        Some(k) if !k.trim().is_empty() => k,
        _ => RELEASE_PUBLIC_KEY,
    }
}

/// Returns the canonical platform identifier for update filtering (e.g., `windows-x86_64`, `linux-x86_64`).
/// Overridable via `DAUMHOST_UPDATE_PLATFORM` for testing.
pub fn current_target_platform() -> String {
    if let Ok(over) = std::env::var("DAUMHOST_UPDATE_PLATFORM") {
        if !over.trim().is_empty() {
            return over.trim().to_ascii_lowercase();
        }
    }
    let os = match std::env::consts::OS {
        "windows" => "windows",
        "linux" => "linux",
        "macos" => "macos",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        other => other,
    };
    format!("{os}-{arch}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    Stable,
    Preview,
}

impl Default for UpdateChannel {
    fn default() -> Self {
        Self::Stable
    }
}

impl UpdateChannel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Preview => "preview",
        }
    }

    pub fn parse(s: &str) -> CoreResult<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "stable" => Ok(Self::Stable),
            "preview" | "prerelease" | "beta" => Ok(Self::Preview),
            _ => Err(CoreError::InvalidInput(
                "channel must be stable or preview".into(),
            )),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedReleaseEnvelope {
    pub manifest: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseFileEntry {
    pub sha256: String,
    pub size: u64,
    #[serde(default)]
    pub asset: Option<String>,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub executable: bool,
}

/// Select manifest entries applicable to `platform` (entries without `platform` apply to all platforms).
pub fn select_manifest_files<'a>(
    manifest: &'a ReleaseManifest,
    platform: &str,
) -> Vec<(&'a String, &'a ReleaseFileEntry)> {
    manifest
        .files
        .iter()
        .filter(|(_, entry)| match entry.platform.as_deref() {
            None => true,
            Some(p) if p.trim().is_empty() => true,
            Some(p) => p.eq_ignore_ascii_case(platform),
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub published: Option<String>,
    pub files: BTreeMap<String, ReleaseFileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub html_url: Option<String>,
    #[serde(default)]
    pub assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCandidate {
    pub version: String,
    pub tag: String,
    pub prerelease: bool,
    pub channel: UpdateChannel,
    pub published_at: Option<String>,
    pub html_url: Option<String>,
    pub notes: String,
    pub manifest_url: String,
    pub assets: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateRollbackRecord {
    pub from_version: String,
    pub to_version: String,
    pub backup_dir: String,
    pub files: Vec<String>,
    pub created_files: Vec<String>,
    #[serde(default)]
    pub rolled_back: bool,
    /// Set before any replacement and cleared only after a complete install or restore.
    #[serde(default)]
    pub recovery_required: bool,
    /// Canonical installation directory whose files this receipt owns.
    /// Missing in historical receipts, which cannot safely identify an installation.
    #[serde(default)]
    pub install_root: Option<PathBuf>,
    /// The separately located desktop executable backed up in backup_dir. Bind the
    /// receipt to that installation so another desktop cannot consume its backup.
    #[serde(default)]
    pub desktop_alias_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateApplyOutcome {
    pub version: String,
    pub rolled_back: bool,
    pub files_updated: Vec<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_start_matches('v');
        let main_and_build = trimmed.split('+').next()?;
        let mut split = main_and_build.splitn(2, '-');
        let core = split.next()?;
        let pre = split.next().filter(|s| !s.is_empty()).map(|s| s.to_string());
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() != 3 {
            return None;
        }
        Some(Self {
            major: parts[0].parse().ok()?,
            minor: parts[1].parse().ok()?,
            patch: parts[2].parse().ok()?,
            pre,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        self.pre.is_some()
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let a_parts: Vec<&str> = a.split('.').collect();
    let b_parts: Vec<&str> = b.split('.').collect();
    for (pa, pb) in a_parts.iter().zip(b_parts.iter()) {
        let ord = match (pa.parse::<u64>(), pb.parse::<u64>()) {
            (Ok(na), Ok(nb)) => na.cmp(&nb),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => pa.cmp(pb),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a_parts.len().cmp(&b_parts.len())
}

pub fn is_newer(a: &str, b: &str) -> bool {
    match (SemVer::parse(a), SemVer::parse(b)) {
        (Some(x), Some(y)) => x > y,
        _ => false,
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

pub fn open_release(text: &str, pem_key: &str) -> CoreResult<ReleaseManifest> {
    let outer: SignedReleaseEnvelope =
        serde_json::from_str(text).map_err(|_| CoreError::InvalidInput("release: not JSON".into()))?;
    let verifying_key = VerifyingKey::from_public_key_pem(pem_key)
        .map_err(|e| CoreError::Internal(format!("invalid release public key: {e}")))?;
    let sig_bytes = base64::engine::general_purpose::STANDARD
        .decode(outer.signature.trim())
        .map_err(|_| CoreError::InvalidInput("release: invalid signature base64".into()))?;
    let sig = Signature::from_slice(&sig_bytes)
        .map_err(|_| CoreError::InvalidInput("release: invalid signature length".into()))?;
    verifying_key
        .verify(outer.manifest.as_bytes(), &sig)
        .map_err(|_| CoreError::Denied("release: not signed with the release key".into()))?;

    let manifest: ReleaseManifest = serde_json::from_str(&outer.manifest)
        .map_err(|_| CoreError::InvalidInput("release: invalid manifest JSON".into()))?;
    if manifest.name != "daumhost" || SemVer::parse(&manifest.version).is_none() {
        return Err(CoreError::InvalidInput("release: not a daumhost release".into()));
    }
    for (path, f) in &manifest.files {
        if !safe_rel(path)
            || path == RELEASE_FILE
            || f.sha256.len() != 64
            || !f.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(CoreError::InvalidInput(format!(
                "release: a file listed wrongly: {path}"
            )));
        }
    }
    Ok(manifest)
}

/// Select the newest eligible GitHub Release for the requested channel (`stable` vs `preview`).
pub fn select_github_release(
    releases: &[GitHubRelease],
    current_version: &str,
    channel: UpdateChannel,
) -> Option<UpdateCandidate> {
    let cur = SemVer::parse(current_version)?;
    let mut best: Option<(SemVer, UpdateCandidate)> = None;

    for rel in releases {
        if rel.draft {
            continue;
        }
        let Some(ver) = SemVer::parse(&rel.tag_name) else {
            continue;
        };
        let is_pre = rel.prerelease || ver.is_prerelease();
        if channel == UpdateChannel::Stable && is_pre {
            continue;
        }
        if ver <= cur {
            continue;
        }
        let Some(manifest_asset) = rel
            .assets
            .iter()
            .find(|a| a.name == RELEASE_FILE || a.name == "daumhost-manifest.json")
        else {
            // An incomplete release is not installable, but other listed releases may be.
            continue;
        };
        let mut assets_map = BTreeMap::new();
        for a in &rel.assets {
            assets_map.insert(a.name.clone(), a.browser_download_url.clone());
        }
        let candidate = UpdateCandidate {
            version: rel.tag_name.trim_start_matches('v').to_string(),
            tag: rel.tag_name.clone(),
            prerelease: is_pre,
            channel: if is_pre {
                UpdateChannel::Preview
            } else {
                UpdateChannel::Stable
            },
            published_at: rel.published_at.clone(),
            html_url: rel.html_url.clone(),
            notes: rel.body.clone().unwrap_or_default(),
            manifest_url: manifest_asset.browser_download_url.clone(),
            assets: assets_map,
        };
        if best.as_ref().map(|(bv, _)| &ver > bv).unwrap_or(true) {
            best = Some((ver, candidate));
        }
    }
    best.map(|(_, c)| c)
}

pub async fn check_github_releases(
    client: &reqwest::Client,
    api_base: &str,
    repo: &str,
    current_version: &str,
    channel: UpdateChannel,
) -> CoreResult<Option<UpdateCandidate>> {
    let url = format!(
        "{}/repos/{}/releases?per_page=20",
        api_base.trim_end_matches('/'),
        repo.trim_matches('/')
    );
    let api_result: CoreResult<Option<UpdateCandidate>> = async {
        let resp = client
            .get(&url)
            .header("User-Agent", format!("daumhost/{current_version}"))
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| CoreError::Internal(format!("GitHub Releases request failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(CoreError::Internal(format!(
                "GitHub Releases API returned HTTP {}",
                resp.status().as_u16()
            )));
        }
        let releases: Vec<GitHubRelease> = resp
            .json()
            .await
            .map_err(|e| CoreError::Internal(format!("invalid GitHub Releases JSON: {e}")))?;
        Ok(select_github_release(&releases, current_version, channel))
    }
    .await;

    if api_result.is_ok() || channel != UpdateChannel::Stable || api_base != DEFAULT_GITHUB_API {
        return api_result;
    }

    // Fallback: bypass api.github.com rate limits by reading the signed latest release.json directly.
    let api_err = api_result.unwrap_err();
    let repo_clean = repo.trim_matches('/');
    let manifest_url = format!("https://github.com/{repo_clean}/releases/latest/download/{RELEASE_FILE}");
    let fallback = async {
        let resp = client
            .get(&manifest_url)
            .header("User-Agent", format!("daumhost/{current_version}"))
            .send()
            .await
            .map_err(|e| CoreError::Internal(format!("fallback manifest request failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(CoreError::Internal(format!(
                "fallback manifest returned HTTP {}",
                resp.status().as_u16()
            )));
        }
        let raw_text = resp
            .text()
            .await
            .map_err(|e| CoreError::Internal(format!("invalid release.json body: {e}")))?;
        let pubkey = std::env::var("DAUMHOST_UPDATE_PUBKEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| default_release_public_key().to_string());
        let manifest = open_release(&raw_text, &pubkey)?;
        let current = SemVer::parse(current_version)
            .ok_or_else(|| CoreError::Internal("invalid current version".into()))?;
        let latest = SemVer::parse(&manifest.version)
            .ok_or_else(|| CoreError::Internal("invalid latest manifest version".into()))?;
        if latest <= current {
            return Ok(None);
        }
        let tag = format!("v{}", manifest.version.trim_start_matches('v'));
        let dl_base = format!("https://github.com/{repo_clean}/releases/download/{tag}");
        let mut assets = BTreeMap::new();
        for (rel_path, entry) in &manifest.files {
            let asset_name = entry.asset.as_deref().unwrap_or(rel_path.as_str());
            assets.insert(asset_name.to_string(), format!("{dl_base}/{asset_name}"));
        }
        Ok(Some(UpdateCandidate {
            version: manifest.version,
            tag: tag.clone(),
            prerelease: false,
            channel: UpdateChannel::Stable,
            published_at: None,
            html_url: Some(format!("https://github.com/{repo_clean}/releases/tag/{tag}")),
            notes: String::new(),
            manifest_url: format!("{dl_base}/{RELEASE_FILE}"),
            assets,
        }))
    }
    .await;

    fallback.map_err(|fb_err| CoreError::Internal(format!("{api_err}; {fb_err}")))
}

/// Download signed manifest & assets, verify Ed25519 signature + SHA-256, atomically apply with
/// backup, run `self_check`, and automatically roll back on any install or verification failure.
pub async fn apply_github_update<F>(
    client: &reqwest::Client,
    candidate: &UpdateCandidate,
    install_dir: &Path,
    data_dir: &Path,
    current_version: &str,
    pubkey_pem: &str,
    desktop_exe: Option<&Path>,
    self_check: F,
) -> CoreResult<UpdateApplyOutcome>
where
    F: FnOnce(&Path, &ReleaseManifest) -> CoreResult<()>,
{
    if has_recovery_required(data_dir) {
        return Err(CoreError::InvalidInput("上次更新尚未完成恢复，请先回滚".into()));
    }
    // Resolve the actual installation once. A junction/symlink or another installation
    // sharing the data directory must not redirect a later rollback.
    let install_root = canonical_install_root(install_dir)?;
    let install_dir = install_root.as_path();
    // 1. Download and verify Ed25519-signed release manifest
    let manifest_resp = client
        .get(&candidate.manifest_url)
        .header("User-Agent", format!("daumhost/{current_version}"))
        .send()
        .await
        .map_err(|e| CoreError::Internal(format!("failed to download release manifest: {e}")))?;
    if !manifest_resp.status().is_success() {
        return Err(CoreError::Internal(format!(
            "manifest download failed: HTTP {}",
            manifest_resp.status().as_u16()
        )));
    }
    let manifest_text = manifest_resp
        .text()
        .await
        .map_err(|e| CoreError::Internal(format!("failed reading manifest body: {e}")))?;
    let manifest = open_release(&manifest_text, pubkey_pem)?;
    if manifest.version.trim_start_matches('v') != candidate.version.trim_start_matches('v') {
        return Err(CoreError::Denied(format!(
            "manifest version {} does not match GitHub release {}",
            manifest.version, candidate.version
        )));
    }

    // 2. Filter manifest entries for current platform, download to staging, and verify exact size & SHA-256
    let target_platform = current_target_platform();
    let target_files = select_manifest_files(&manifest, &target_platform);
    if target_files.is_empty() {
        return Err(CoreError::NotFound(format!(
            "release manifest contains no files for platform {target_platform}"
        )));
    }

    let desktop_rel = if cfg!(windows) { "daumhost-desktop.exe" } else { "daumhost-desktop" };
    let desktop_install = install_dir.join(desktop_rel);
    // A launched desktop is part of the same transaction, not an optional best-effort copy.
    // Require its signed platform asset before touching installed files.
    let desktop_alias = if let Some(exe) = desktop_exe {
        let exe = canonical_desktop_target(exe)?;
        if !target_files.iter().any(|(rel, _)| rel.as_str() == desktop_rel) {
            return Err(CoreError::NotFound("发布缺少当前平台的桌面客户端，未安装更新".into()));
        }
        (!same_path(&exe, &desktop_install)).then_some(exe)
    } else {
        None
    };

    let staging_dir = data_dir
        .join("update-staging")
        .join(manifest.version.replace('/', "_"));
    let _ = fs::remove_dir_all(&staging_dir);
    fs::create_dir_all(&staging_dir)?;

    for (rel_path, entry) in &target_files {
        let asset_name = entry.asset.as_deref().unwrap_or(rel_path.as_str());
        let download_url = candidate
            .assets
            .get(asset_name)
            .or_else(|| candidate.assets.get(*rel_path))
            .ok_or_else(|| {
                CoreError::NotFound(format!("release asset missing for {rel_path} ({asset_name})"))
            })?;
        let resp = client
            .get(download_url)
            .header("User-Agent", format!("daumhost/{current_version}"))
            .send()
            .await
            .map_err(|e| CoreError::Internal(format!("failed downloading {asset_name}: {e}")))?;
        if !resp.status().is_success() {
            return Err(CoreError::Internal(format!(
                "download {asset_name} failed: HTTP {}",
                resp.status().as_u16()
            )));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| CoreError::Internal(format!("failed reading {asset_name}: {e}")))?;
        if bytes.len() as u64 != entry.size {
            return Err(CoreError::Denied(format!(
                "size mismatch for {rel_path}: expected {}, got {}",
                entry.size,
                bytes.len()
            )));
        }
        let got_hash = sha256_hex(&bytes);
        if got_hash != entry.sha256 {
            return Err(CoreError::Denied(format!(
                "SHA-256 mismatch for {rel_path}: expected {}, got {got_hash}",
                entry.sha256
            )));
        }
        let staged_path = staging_dir.join(rel_path);
        if let Some(parent) = staged_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&staged_path, &bytes)?;
        #[cfg(unix)]
        if entry.executable {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&staged_path, fs::Permissions::from_mode(0o755));
        }
    }

    // 3. Backup existing target files (and obsolete files from prior manifest) before modifying install_dir
    let prev_manifest = fs::read_to_string(install_dir.join(RELEASE_FILE))
        .ok()
        .and_then(|s| open_release(&s, pubkey_pem).ok());
    let (_, obsolete_files) = match prev_manifest.as_ref() {
        Some(prev) => diff_release(install_dir, Some(prev), &manifest),
        None => (Vec::new(), Vec::new()),
    };
    let obsolete_files: Vec<String> = obsolete_files
        .into_iter()
        .filter(|rel| {
            let entry_plat = prev_manifest
                .as_ref()
                .and_then(|pm| pm.files.get(rel))
                .and_then(|f| f.platform.as_deref());
            entry_plat.is_none() || entry_plat == Some(target_platform.as_str())
        })
        .collect();

    let backup_dir = data_dir
        .join("update-backup")
        .join(format!("from-{}", current_version.replace('/', "_")));
    let _ = fs::remove_dir_all(&backup_dir);
    fs::create_dir_all(&backup_dir)?;

    let mut backed_up = Vec::new();
    let mut created_files = Vec::new();
    for (rel_path, _) in &target_files {
        let target = install_dir.join(rel_path);
        if target.exists() {
            let bak = backup_dir.join(rel_path);
            if let Some(parent) = bak.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&target, &bak)?;
            backed_up.push((*rel_path).clone());
        } else {
            created_files.push((*rel_path).clone());
        }
    }
    for rel_path in &obsolete_files {
        let target = install_dir.join(rel_path);
        if target.exists() {
            let bak = backup_dir.join(rel_path);
            if let Some(parent) = bak.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&target, &bak)?;
            if !backed_up.contains(rel_path) {
                backed_up.push(rel_path.clone());
            }
        }
    }

    if let Some(alias) = desktop_alias.as_deref() {
        // Back up the real desktop binary before modifying either installation.
        fs::copy(alias, backup_dir.join("desktop-alias.bak"))?;
    }

    let release_dst = install_dir.join(RELEASE_FILE);
    if release_dst.exists() {
        fs::copy(&release_dst, backup_dir.join(RELEASE_FILE))?;
        backed_up.push(RELEASE_FILE.to_string());
    } else {
        created_files.push(RELEASE_FILE.to_string());
    }
    let staged_release = staging_dir.join(RELEASE_FILE);
    fs::write(&staged_release, &manifest_text)?;

    let record = UpdateRollbackRecord {
        from_version: current_version.to_string(),
        to_version: manifest.version.clone(),
        backup_dir: backup_dir.to_string_lossy().to_string(),
        files: backed_up.clone(),
        created_files,
        rolled_back: false,
        recovery_required: true,
        install_root: Some(install_root.clone()),
        desktop_alias_path: desktop_alias.clone(),
    };
    store_rollback_record(data_dir, &record)?;

    // 4. Apply staged files atomically; remove obsolete files; roll back automatically on error
    let apply_result: CoreResult<()> = (|| {
        for (rel_path, entry) in &target_files {
            let src = staging_dir.join(rel_path);
            let dst = install_dir.join(rel_path);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            replace_file_atomic(&src, &dst)?;
            #[cfg(unix)]
            if entry.executable {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(0o755));
            }
        }
        self_check(install_dir, &manifest)?;
        replace_file_atomic(&staged_release, &release_dst)?;
        for rel_path in &obsolete_files {
            let _ = fs::remove_file(install_dir.join(rel_path));
        }
        if let Some(alias) = desktop_alias.as_deref() {
            replace_file_atomic(&desktop_install, alias)
                .map_err(|err| CoreError::Internal(format!("桌面客户端原地更新失败：{err}")))?;
        }
        let mut complete = record.clone();
        complete.recovery_required = false;
        store_rollback_record(data_dir, &complete)

    })();

    let _ = fs::remove_dir_all(&staging_dir);

    match apply_result {
        Ok(()) => Ok(UpdateApplyOutcome {
            version: manifest.version.clone(),
            rolled_back: false,
            files_updated: target_files.iter().map(|(p, _)| (*p).clone()).collect(),
            message: format!("已更新至版本 {}", manifest.version),
        }),
        Err(err) => {
            if let Err(restore_err) = finish_rollback(install_dir, data_dir, record, |receipt| {
                if let Some(alias) = desktop_alias.as_deref() {
                    restore_desktop_alias(Path::new(&receipt.backup_dir), alias)?;
                }
                Ok(())
            }) {
                return Err(CoreError::RecoveryRequired(format!("安装失败（{err}）；自动回滚未完成（{restore_err}），必须先恢复旧版")));
            }

            Ok(UpdateApplyOutcome {
                version: current_version.to_string(),
                rolled_back: true,
                files_updated: Vec::new(),
                message: format!("安装校验失败（{err}），已自动回滚至 {current_version}"),
            })
        }
    }
}

fn canonical_install_root(path: &Path) -> CoreResult<PathBuf> {
    let root = fs::canonicalize(path)?;
    if !root.is_dir() {
        return Err(CoreError::InvalidInput("后台安装目录不可用".into()));
    }
    Ok(root)
}

fn canonical_desktop_target(path: &Path) -> CoreResult<PathBuf> {
    if !path.is_absolute() {
        return Err(CoreError::InvalidInput("桌面客户端路径不是绝对路径".into()));
    }
    let parent = path.parent().ok_or_else(|| CoreError::InvalidInput("桌面客户端路径无效".into()))?;
    let name = path.file_name().ok_or_else(|| CoreError::InvalidInput("桌面客户端路径无效".into()))?;
    // Canonicalize the parent, not the executable: the file itself can be absent
    // after an interrupted replacement and still needs to be restored.
    Ok(canonical_install_root(parent)?.join(name))
}

fn checked_rollback_record(
    install_dir: &Path,
    data_dir: &Path,
    desktop_exe: Option<&Path>,
) -> CoreResult<UpdateRollbackRecord> {
    let record = read_rollback_record(data_dir)?;
    if record.rolled_back {
        return Err(CoreError::NotFound("该备份已回滚，不能重复执行".into()));
    }
    let recorded_root = record.install_root.as_deref().ok_or_else(|| {
        CoreError::InvalidInput("历史回滚备份没有记录原后台安装目录，无法安全确认归属；已保留备份，请先确认并修复原安装".into())
    })?;
    if !recorded_root.is_absolute()
        || !same_path(recorded_root, &canonical_install_root(install_dir)?)
    {
        return Err(CoreError::InvalidInput("回滚备份属于另一处后台安装，请从原安装发起回滚".into()));
    }
    if let Some(recorded_alias) = record.desktop_alias_path.as_deref() {
        let exe = desktop_exe.ok_or_else(|| {
            CoreError::InvalidInput("未找到桌面客户端路径，请从原桌面应用发起回滚".into())
        })?;
        if !same_path(recorded_alias, &canonical_desktop_target(exe)?) {
            return Err(CoreError::InvalidInput("回滚备份属于另一处桌面安装，请从原桌面应用发起回滚".into()));
        }
    }
    Ok(record)
}

/// Read-only preflight for callers which change persistent settings before executing rollback.
pub fn validate_rollback_target(
    install_dir: &Path,
    data_dir: &Path,
    desktop_exe: Option<&Path>,
) -> CoreResult<()> {
    checked_rollback_record(install_dir, data_dir, desktop_exe).map(|_| ())
}

pub fn rollback_last_update(
    install_dir: &Path,
    data_dir: &Path,
    desktop_exe: Option<&Path>,
    restore_desktop: impl FnOnce(&UpdateRollbackRecord) -> CoreResult<()>,
) -> CoreResult<String> {
    // Check both identities before publishing a recovery marker or touching a single file.
    let record = checked_rollback_record(install_dir, data_dir, desktop_exe)?;
    let root = record.install_root.clone().expect("validated install root");
    let from_version = record.from_version.clone();
    finish_rollback(&root, data_dir, record, restore_desktop)
        .map_err(|err| CoreError::RecoveryRequired(err.to_string()))?;
    Ok(from_version)
}

fn read_rollback_record(data_dir: &Path) -> CoreResult<UpdateRollbackRecord> {
    let raw = fs::read_to_string(data_dir.join("rollback.json"))
        .map_err(|_| CoreError::NotFound("没有可用的回滚备份".into()))?;
    Ok(serde_json::from_str(&raw)?)
}

fn store_rollback_record(data_dir: &Path, record: &UpdateRollbackRecord) -> CoreResult<()> {
    let stage = data_dir.join("rollback.stage");
    fs::write(&stage, serde_json::to_string_pretty(record)?)?;
    let result = replace_file_atomic(&stage, &data_dir.join("rollback.json"));
    let _ = fs::remove_file(stage);
    result
}

pub fn has_recovery_required(data_dir: &Path) -> bool {
    match read_rollback_record(data_dir) {
        Ok(record) => !record.rolled_back && record.recovery_required,
        // A present but unreadable receipt or an interrupted receipt publication is not
        // evidence that installation/recovery succeeded. Fail closed until repaired.
        Err(_) => data_dir.join("rollback.json").exists()
            || data_dir.join("rollback.stage").exists()
            || fs::read_dir(data_dir).ok().is_some_and(|entries| {
                entries.flatten().any(|entry| entry.file_name().to_string_lossy().starts_with("rollback.json.old-"))
            }),
    }
}

pub fn has_rollback_backup(data_dir: &Path) -> Option<String> {
    let record = read_rollback_record(data_dir).ok()?;
    (!record.rolled_back && Path::new(&record.backup_dir).is_dir()).then_some(record.from_version)
}

fn finish_rollback(
    install_dir: &Path,
    data_dir: &Path,
    mut record: UpdateRollbackRecord,
    restore_desktop: impl FnOnce(&UpdateRollbackRecord) -> CoreResult<()>,
) -> CoreResult<()> {
    // Persist recovery intent before any restore; a failed or interrupted rollback must
    // never be mistaken for a completed installation by the next daemon process.
    record.recovery_required = true;
    store_rollback_record(data_dir, &record)?;
    if record.desktop_alias_path.is_some() && !Path::new(&record.backup_dir).join("desktop-alias.bak").is_file() {
        return Err(CoreError::NotFound("回滚备份缺少桌面客户端".into()));
    }
    restore_backup(install_dir, &record)?;
    restore_desktop(&record)?;
    record.rolled_back = true;
    record.recovery_required = false;
    store_rollback_record(data_dir, &record)
}

fn restore_backup(install_dir: &Path, record: &UpdateRollbackRecord) -> CoreResult<()> {
    let backup_dir = PathBuf::from(&record.backup_dir);
    // Check the entire backup before touching the live copy; an incomplete restore is not success.
    for rel in &record.files {
        if !backup_dir.join(rel).is_file() {
            return Err(CoreError::NotFound(format!("回滚备份缺少 {rel}")));
        }
    }
    // Restore the old bundles before publishing their index. Keep the new assets until then.
    for rel in record.files.iter().filter(|p| p.as_str() != "web/index.html")
        .chain(record.files.iter().filter(|p| p.as_str() == "web/index.html"))
    {
        let dst = install_dir.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        replace_file_atomic(&backup_dir.join(rel), &dst)?;
    }
    for rel in &record.created_files {
        if let Err(err) = fs::remove_file(install_dir.join(rel)) {
            if err.kind() != std::io::ErrorKind::NotFound {
                return Err(err.into());
            }
        }
    }
    Ok(())
}

// If an alias replacement failed before changing the old file, avoid replacing the
// already-correct executable again (e.g. its directory may be locked on Windows).
pub fn restore_desktop_alias(backup_dir: &Path, dst: &Path) -> CoreResult<()> {
    let backup = backup_dir.join("desktop-alias.bak");
    if !backup.is_file() {
        return Err(CoreError::NotFound("回滚备份缺少桌面客户端".into()));
    }
    if files_equal(&backup, dst).unwrap_or(false) {
        return Ok(());
    }
    replace_file_atomic(&backup, dst)
}

fn files_equal(a: &Path, b: &Path) -> std::io::Result<bool> {
    let mut a = fs::File::open(a)?;
    let mut b = fs::File::open(b)?;
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let mut aa = [0u8; 64 * 1024];
    let mut bb = [0u8; 64 * 1024];
    loop {
        let n = a.read(&mut aa)?;
        if n == 0 {
            return Ok(true);
        }
        b.read_exact(&mut bb[..n])?;
        if aa[..n] != bb[..n] {
            return Ok(false);
        }
    }
}

pub fn replace_file_atomic(src: &Path, dst: &Path) -> CoreResult<()> {
    let tmp = dst.with_extension("new.tmp");
    fs::copy(src, &tmp)?;
    #[cfg(unix)]
    {
        if let Ok(meta) = fs::metadata(dst) {
            let _ = fs::set_permissions(&tmp, meta.permissions());
        }
    }
    if fs::rename(&tmp, dst).is_err() {
        // Windows cannot overwrite a running executable in-place; move it aside with a timestamped name.
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let name = dst
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        let old = dst.with_file_name(format!("{name}.old-{ts}"));
        if dst.exists() {
            fs::rename(dst, &old)?;
        }
        if let Err(e) = fs::rename(&tmp, dst) {
            let _ = fs::rename(&old, dst);
            let _ = fs::remove_file(&tmp);
            return Err(CoreError::Io(e));
        }
    }
    Ok(())
}

/// Remove stale `.old` / `.old-<ts>` files left over from prior in-place Windows updates.
pub fn clear_old_backups(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let s = name.to_string_lossy();
        if s.ends_with(".old") || s.contains(".old-") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub fn diff_release(
    root: &Path,
    now: Option<&ReleaseManifest>,
    next: &ReleaseManifest,
) -> (Vec<String>, Vec<String>) {
    let fetch = next
        .files
        .iter()
        .filter(|(path, f)| {
            let same_hash = now
                .and_then(|n| n.files.get(*path))
                .map(|cur| cur.sha256 == f.sha256)
                .unwrap_or(false);
            !same_hash || !root.join(path).exists()
        })
        .map(|(p, _)| p.clone())
        .collect();
    let drop = now
        .map(|n| {
            n.files
                .keys()
                .filter(|p| !next.files.contains_key(*p))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    (fetch, drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Json, Router};
    use ed25519_dalek::{pkcs8::EncodePublicKey, Signer, SigningKey};

    #[test]
    fn test_platform_manifest_filtering() {
        let mut files = BTreeMap::new();
        files.insert(
            "daumhostd.exe".into(),
            ReleaseFileEntry {
                sha256: "a".repeat(64),
                size: 10,
                asset: Some("daumhostd-windows-x86_64.exe".into()),
                platform: Some("windows-x86_64".into()),
                executable: true,
            },
        );
        files.insert(
            "daumhostd".into(),
            ReleaseFileEntry {
                sha256: "b".repeat(64),
                size: 12,
                asset: Some("daumhostd-linux-x86_64".into()),
                platform: Some("linux-x86_64".into()),
                executable: true,
            },
        );
        files.insert(
            "README.txt".into(),
            ReleaseFileEntry {
                sha256: "c".repeat(64),
                size: 5,
                asset: Some("README.txt".into()),
                platform: None,
                executable: false,
            },
        );
        let manifest = ReleaseManifest {
            name: "daumhost".into(),
            version: "0.9.1".into(),
            channel: Some("stable".into()),
            published: None,
            files,
        };
        let linux_files: Vec<&str> = select_manifest_files(&manifest, "linux-x86_64")
            .into_iter()
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(linux_files, vec!["README.txt", "daumhostd"]);
        let win_files: Vec<&str> = select_manifest_files(&manifest, "windows-x86_64")
            .into_iter()
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(win_files, vec!["README.txt", "daumhostd.exe"]);
    }

    #[test]
    fn test_semver_and_channel_filtering() {
        assert!(is_newer("0.9.1", "0.9.0"));
        assert!(is_newer("0.9.1", "0.9.1-rc.2"));
        assert!(is_newer("0.9.1-rc.2", "0.9.1-rc.1"));
        assert!(is_newer("0.9.1-rc.1", "0.9.1-beta.9"));
        assert!(is_newer("0.9.1-alpha.1", "0.9.0"));
        assert!(!is_newer("0.9.0", "0.9.0"));

        let releases = vec![
            GitHubRelease {
                tag_name: "v0.9.2-rc.1".into(),
                name: Some("Preview".into()),
                body: Some("Preview notes".into()),
                draft: false,
                prerelease: true,
                published_at: None,
                html_url: None,
                assets: vec![GitHubAsset {
                    name: "release.json".into(),
                    browser_download_url: "http://example/pre/release.json".into(),
                    size: 10,
                }],
            },
            GitHubRelease {
                tag_name: "v0.9.1".into(),
                name: Some("Stable".into()),
                body: Some("Stable notes".into()),
                draft: false,
                prerelease: false,
                published_at: None,
                html_url: None,
                assets: vec![GitHubAsset {
                    name: "release.json".into(),
                    browser_download_url: "http://example/stable/release.json".into(),
                    size: 10,
                }],
            },
        ];

        let stable = select_github_release(&releases, "0.9.0", UpdateChannel::Stable).unwrap();
        assert_eq!(stable.version, "0.9.1");
        assert!(!stable.prerelease);

        let preview = select_github_release(&releases, "0.9.0", UpdateChannel::Preview).unwrap();
        assert_eq!(preview.version, "0.9.2-rc.1");
        assert!(preview.prerelease);

        // A newer release without a manifest must neither mask nor erase a valid candidate.
        let mut incomplete = releases[1].clone();
        incomplete.tag_name = "v0.9.3".into();
        incomplete.assets.clear();
        for index in [0, releases.len()] {
            let mut mixed = releases.clone();
            mixed.insert(index, incomplete.clone());
            assert_eq!(
                select_github_release(&mixed, "0.9.0", UpdateChannel::Stable).unwrap().version,
                "0.9.1"
            );
            assert_eq!(
                select_github_release(&mixed, "0.9.0", UpdateChannel::Preview).unwrap().version,
                "0.9.2-rc.1"
            );
        }
    }

    #[tokio::test]
    async fn test_github_update_sign_verify_install_and_rollback() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let pub_pem = signing_key
            .verifying_key()
            .to_public_key_pem(ed25519_dalek::pkcs8::spki::der::pem::LineEnding::LF)
            .unwrap();

        let new_payload = b"daumhost-binary-v0.9.2-preview".to_vec();
        let mut files = BTreeMap::new();
        files.insert(
            "daumhostd.bin".into(),
            ReleaseFileEntry {
                sha256: sha256_hex(&new_payload),
                size: new_payload.len() as u64,
                asset: Some("daumhostd-linux.bin".into()),
                platform: None,
                executable: false,
            },
        );
        let desktop_rel = if cfg!(windows) { "daumhost-desktop.exe" } else { "daumhost-desktop" };
        files.insert(desktop_rel.into(), ReleaseFileEntry {
            sha256: sha256_hex(&new_payload),
            size: new_payload.len() as u64,
            asset: Some("daumhostd-linux.bin".into()),
            platform: None,
            executable: false,
        });
        let manifest = ReleaseManifest {
            name: "daumhost".into(),
            version: "0.9.2-rc.1".into(),
            channel: Some("preview".into()),
            published: None,
            files,
        };
        let manifest_str = serde_json::to_string(&manifest).unwrap();
        let sig_b64 = base64::engine::general_purpose::STANDARD
            .encode(signing_key.sign(manifest_str.as_bytes()).to_bytes());
        let envelope = serde_json::to_string(&SignedReleaseEnvelope {
            manifest: manifest_str,
            signature: sig_b64,
        })
        .unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        let rel_json = vec![GitHubRelease {
            tag_name: "v0.9.2-rc.1".into(),
            name: Some("Preview 0.9.2-rc.1".into()),
            body: Some("Preview build".into()),
            draft: false,
            prerelease: true,
            published_at: Some("2026-12-18T12:00:00Z".into()),
            html_url: Some(format!("{base}/release")),
            assets: vec![
                GitHubAsset {
                    name: "release.json".into(),
                    browser_download_url: format!("{base}/dl/release.json"),
                    size: envelope.len() as u64,
                },
                GitHubAsset {
                    name: "daumhostd-linux.bin".into(),
                    browser_download_url: format!("{base}/dl/daumhostd-linux.bin"),
                    size: new_payload.len() as u64,
                },
            ],
        }];

        let env_clone = envelope.clone();
        let payload_clone = new_payload.clone();
        let app = Router::new()
            .route(
                "/repos/daum110715/daumhost/releases",
                get(move || {
                    let r = rel_json.clone();
                    async move { Json(r) }
                }),
            )
            .route(
                "/dl/release.json",
                get(move || {
                    let e = env_clone.clone();
                    async move { e }
                }),
            )
            .route(
                "/dl/daumhostd-linux.bin",
                get(move || {
                    let p = payload_clone.clone();
                    async move { p }
                }),
            );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        // Stable channel must skip prerelease
        let none_stable = check_github_releases(
            &client,
            &base,
            "daum110715/daumhost",
            "0.9.0",
            UpdateChannel::Stable,
        )
        .await
        .unwrap();
        assert!(none_stable.is_none());

        // Preview channel picks v0.9.2-rc.1
        let cand = check_github_releases(
            &client,
            &base,
            "daum110715/daumhost",
            "0.9.0",
            UpdateChannel::Preview,
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(cand.version, "0.9.2-rc.1");

        let tmp = tempfile::tempdir().unwrap();
        let install_dir = tmp.path().join("install");
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&install_dir).unwrap();
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(install_dir.join("daumhostd.bin"), b"old-v0.9.0").unwrap();

        // 1. Failing self-check must automatically roll back to old-v0.9.0
        let rollback_out = apply_github_update(
            &client,
            &cand,
            &install_dir,
            &data_dir,
            "0.9.0",
            &pub_pem,
            None,
            |_dir, _m| Err(CoreError::Internal("simulated startup crash".into())),
        )
        .await
        .unwrap();
        assert!(rollback_out.rolled_back);
        assert_eq!(
            fs::read(install_dir.join("daumhostd.bin")).unwrap(),
            b"old-v0.9.0"
        );

        assert!(!has_recovery_required(&data_dir));

        // A failed replacement of the separately installed desktop must roll the entire
        // update back. Force an ordinary local I/O error by occupying the copy destination.
        let alias_dir = tmp.path().join("desktop");
        fs::create_dir(&alias_dir).unwrap();
        let alias = alias_dir.join(desktop_rel);
        let blocked = alias.with_extension("new.tmp");
        fs::write(&alias, b"old-desktop").unwrap();
        fs::create_dir(&blocked).unwrap();

        let alias_failed = apply_github_update(
            &client, &cand, &install_dir, &data_dir, "0.9.0", &pub_pem,
            Some(&alias), |_, _| Ok(()),
        ).await.unwrap();
        assert!(alias_failed.rolled_back);
        assert_eq!(alias_failed.version, "0.9.0");
        assert!(alias_failed.message.contains("桌面客户端原地更新失败"));
        assert_eq!(fs::read(install_dir.join("daumhostd.bin")).unwrap(), b"old-v0.9.0");
        assert!(!install_dir.join(RELEASE_FILE).exists());
        assert_eq!(fs::read(&alias).unwrap(), b"old-desktop");
        assert!(!has_recovery_required(&data_dir));
        assert!(has_rollback_backup(&data_dir).is_none());
        fs::remove_dir(&blocked).unwrap();

        // 2. Passing self-check installs both binaries and supports manual rollback.
        let ok_out = apply_github_update(
            &client,
            &cand,
            &install_dir,
            &data_dir,
            "0.9.0",
            &pub_pem,
            Some(&alias),
            |dir, _m| {
                assert_eq!(fs::read(dir.join("daumhostd.bin")).unwrap(), new_payload);
                Ok(())
            },
        )
        .await
        .unwrap();
        assert!(!ok_out.rolled_back);
        assert_eq!(ok_out.version, "0.9.2-rc.1");
        assert_eq!(
            fs::read(install_dir.join("daumhostd.bin")).unwrap(),
            new_payload
        );

        assert_eq!(fs::read(&alias).unwrap(), new_payload);
        assert!(!has_recovery_required(&data_dir));

        // Both directories may share the daemon data directory. Reject either
        // mismatched identity before touching files or publishing a recovery marker.
        let receipt_path = data_dir.join("rollback.json");
        let receipt_snapshot = fs::read(&receipt_path).unwrap();
        let other_install = tmp.path().join("other-install");
        fs::create_dir(&other_install).unwrap();
        let other_alias = other_install.join("other-desktop");
        fs::write(&other_alias, b"other-alias").unwrap();
        fs::write(other_install.join("daumhostd.bin"), b"other-backend").unwrap();
        fs::write(other_install.join(desktop_rel), b"other-desktop").unwrap();
        fs::write(other_install.join(RELEASE_FILE), b"other-manifest").unwrap();
        for (root, desktop) in [
            (other_install.as_path(), Some(alias.as_path())),
            (install_dir.as_path(), Some(other_alias.as_path())),
            (install_dir.as_path(), None),
        ] {
            assert!(validate_rollback_target(root, &data_dir, desktop).is_err());
            assert!(rollback_last_update(root, &data_dir, desktop, |_| {
                panic!("restore callback must not run for a different installation")
            }).is_err());
            assert_eq!(fs::read(&receipt_path).unwrap(), receipt_snapshot);
            assert_eq!(fs::read(install_dir.join("daumhostd.bin")).unwrap(), new_payload);
            assert_eq!(fs::read(&alias).unwrap(), new_payload);
            assert_eq!(fs::read(&other_alias).unwrap(), b"other-alias");
            assert_eq!(fs::read(other_install.join("daumhostd.bin")).unwrap(), b"other-backend");
            assert_eq!(fs::read(other_install.join(desktop_rel)).unwrap(), b"other-desktop");
            assert_eq!(fs::read(other_install.join(RELEASE_FILE)).unwrap(), b"other-manifest");
        }
        // A historical unbound receipt is retained but never applied on a guessed root.
        let mut legacy: serde_json::Value = serde_json::from_slice(&receipt_snapshot).unwrap();
        legacy.as_object_mut().unwrap().remove("install_root");
        let legacy_bytes = serde_json::to_vec(&legacy).unwrap();
        fs::write(&receipt_path, &legacy_bytes).unwrap();
        assert!(rollback_last_update(&install_dir, &data_dir, Some(&alias), |_| {
            panic!("legacy unbound receipt must not restore any file")
        }).unwrap_err().to_string().contains("历史回滚备份"));
        assert_eq!(fs::read(&receipt_path).unwrap(), legacy_bytes);
        assert_eq!(fs::read(install_dir.join("daumhostd.bin")).unwrap(), new_payload);
        assert_eq!(fs::read(&alias).unwrap(), new_payload);
        fs::write(&receipt_path, &receipt_snapshot).unwrap();

        fs::create_dir(&blocked).unwrap();
        let desktop_failure = rollback_last_update(&install_dir, &data_dir, Some(&alias), |receipt| {
            assert_eq!(receipt.from_version, "0.9.0");
            assert_eq!(receipt.desktop_alias_path, Some(canonical_desktop_target(&alias).unwrap()));
            restore_desktop_alias(Path::new(&receipt.backup_dir), &alias)
        });
        assert!(desktop_failure.is_err());
        assert!(has_recovery_required(&data_dir));
        assert_eq!(has_rollback_backup(&data_dir).as_deref(), Some("0.9.0"));
        let blocked_update = apply_github_update(
            &client, &cand, &install_dir, &data_dir, "0.9.0", &pub_pem,
            Some(&alias), |_, _| Ok(()),
        ).await;
        assert!(blocked_update.is_err());
        fs::remove_dir(&blocked).unwrap();
        let reverted = rollback_last_update(&install_dir, &data_dir, Some(&alias), |receipt| {
            restore_desktop_alias(Path::new(&receipt.backup_dir), &alias)
        }).unwrap();
        assert_eq!(fs::read(&alias).unwrap(), b"old-desktop");
        assert!(!has_recovery_required(&data_dir));
        assert_eq!(reverted, "0.9.0");
        assert!(!install_dir.join(RELEASE_FILE).exists());
        assert!(has_rollback_backup(&data_dir).is_none());
        assert!(rollback_last_update(&install_dir, &data_dir, Some(&alias), |_| Ok(())).is_err());
        assert_eq!(
            fs::read(install_dir.join("daumhostd.bin")).unwrap(),
            b"old-v0.9.0"
        );
    }
}
