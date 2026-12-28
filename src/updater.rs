//! GitHub Releases update checks, verified downloads and detached installers.
//!
//! The repository is public, so update checks are unauthenticated GET requests. Nothing here
//! reads or writes the Azure DevOps or Jira token stores. Network and process work is driven by
//! [`crate::state`] on worker threads; this module only exposes synchronous helpers and tests
//! never call a helper that reaches the network or spawns a process.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::StatusCode;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, ETAG, IF_NONE_MATCH, USER_AGENT};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The public releases page used when an update cannot be installed automatically.
pub const RELEASES_PAGE_URL: &str = "https://github.com/trojanmartin/DevBridge/releases";
/// The unauthenticated releases endpoint for the public repository.
const RELEASES_API_URL: &str = "https://api.github.com/repos/trojanmartin/DevBridge/releases";
/// The unauthenticated latest-release endpoint for the public repository.
pub const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/trojanmartin/DevBridge/releases/latest";
/// Release notes shown in the prompt are plain text and bounded so a huge release body cannot
/// make the modal expensive to lay out.
pub const MAX_NOTES_CHARS: usize = 4_000;

const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const USER_AGENT_VALUE: &str = concat!("DevBridge/", env!("CARGO_PKG_VERSION"));
/// A defensive cap for a portable build archive. The real assets are tens of megabytes.
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
const SUMS_FILE: &str = "SHA256SUMS.txt";

/// A numeric semantic version with an optional pre-release suffix. Build metadata is ignored.
///
/// `v`/`V` prefixes, one to three numeric components and pre-release suffixes such as
/// `-beta.2` or `-rc.1` are accepted. Invalid or ambiguous tags fail closed instead of being
/// compared as strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<String>,
}

impl Version {
    pub fn parse(input: &str) -> Option<Version> {
        let trimmed = input.trim();
        let trimmed = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        if trimmed.is_empty() {
            return None;
        }

        // Build metadata is separated first: it may itself contain hyphens, which must not be
        // mistaken for a pre-release suffix.
        let (trimmed, build) = match trimmed.split_once('+') {
            Some((version, build)) => (version, Some(build)),
            None => (trimmed, None),
        };
        if build.is_some_and(|build| !valid_version_identifiers(build)) {
            return None;
        }

        let (core, pre) = match trimmed.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (trimmed, None),
        };
        let mut numbers = [0_u64; 3];
        let mut components = 0;
        for (index, part) in core.split('.').enumerate() {
            if index >= numbers.len()
                || part.is_empty()
                || !part.bytes().all(|byte| byte.is_ascii_digit())
            {
                return None;
            }
            numbers[index] = part.parse().ok()?;
            components += 1;
        }
        if components == 0 {
            return None;
        }

        let pre = match pre {
            Some(pre) => {
                if !valid_version_identifiers(pre) {
                    return None;
                }
                Some(pre.to_string())
            }
            None => None,
        };

        Some(Version {
            major: numbers[0],
            minor: numbers[1],
            patch: numbers[2],
            pre,
        })
    }
}

/// SemVer dot-separated identifiers: non-empty and restricted to ASCII letters, digits and
/// hyphens. Numeric ordering is applied later, so leading zeroes only affect display.
fn valid_version_identifiers(value: &str) -> bool {
    !value.is_empty()
        && value.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.pre {
            write!(f, "-{pre}")?;
        }
        Ok(())
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(left), Some(right)) => compare_prerelease(left, right),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// SemVer-style identifier comparison: numeric identifiers sort numerically and before
/// alphanumeric identifiers; alphanumeric identifiers compare bytewise.
fn compare_prerelease(left: &str, right: &str) -> Ordering {
    for (left, right) in left.split('.').zip(right.split('.')) {
        let left_number = left.parse::<u64>().ok();
        let right_number = right.parse::<u64>().ok();
        let ordering = match (left_number, right_number) {
            (Some(left), Some(right)) => left.cmp(&right),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => left.cmp(right),
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    left.split('.').count().cmp(&right.split('.').count())
}

/// A GitHub release asset from the latest-release response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

/// The small part of `GET /releases/latest` the updater needs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Release {
    #[serde(default)]
    pub tag_name: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

impl Release {
    pub fn from_json(json: &str) -> Result<Release, String> {
        serde_json::from_str(json)
            .map_err(|error| format!("Could not read the GitHub release response: {error}"))
    }

    pub fn version(&self) -> Result<Version, String> {
        Version::parse(&self.tag_name).ok_or_else(|| {
            format!(
                "Release tag “{}” is not a valid version. Open {RELEASES_PAGE_URL} to install manually.",
                self.tag_name
            )
        })
    }

    /// Plain-text release notes, bounded for the prompt. Empty bodies return an empty string;
    /// the UI supplies its own fallback sentence.
    pub fn notes(&self) -> String {
        bounded_notes(self.body.as_deref().unwrap_or_default())
    }

    /// The downloadable archive size for the running platform, when the release has that asset.
    pub fn download_size(&self) -> Option<u64> {
        let target = Target::current()?;
        let version = self.version().ok()?;
        self.assets
            .iter()
            .find(|asset| asset.name == target.asset_name(&version))
            .map(|asset| asset.size)
    }
}

/// The portable build target used by the release workflow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    MacOsArm64,
    WindowsX64,
}

impl Target {
    /// The target for the running build, or `None` on a platform without a release asset.
    pub fn current() -> Option<Target> {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Some(Target::MacOsArm64)
        } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            Some(Target::WindowsX64)
        } else {
            None
        }
    }

    pub fn asset_name(self, version: &Version) -> String {
        match self {
            Target::MacOsArm64 => format!("DevBridge-{version}-macos-arm64.zip"),
            Target::WindowsX64 => format!("DevBridge-{version}-windows-x64.zip"),
        }
    }

    fn unsupported_message() -> String {
        format!(
            "Automatic updates are not available on {} {}. Open {RELEASES_PAGE_URL} to download the latest release.",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    }
}

/// Select the archive for `target` from a release. Missing assets include the release page so
/// the user can install manually instead of getting stuck in the prompt.
pub fn select_asset(release: &Release, target: Target) -> Result<&ReleaseAsset, String> {
    let version = release.version()?;
    let expected = target.asset_name(&version);
    release
        .assets
        .iter()
        .find(|asset| asset.name == expected)
        .ok_or_else(|| {
            format!(
                "Release {version} does not include {expected}. Open {RELEASES_PAGE_URL} to download it manually."
            )
        })
}

/// The public GitHub API URL for one tagged release. Tags are always `v` plus the version.
fn release_tag_url(version: &Version) -> String {
    format!("{RELEASES_API_URL}/tags/v{version}")
}

fn fetch_release_at(url: &str) -> Result<Release, String> {
    let client = http_client()?;
    let response = client
        .get(url)
        .header(ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .map_err(|error| {
            format!("Could not check GitHub Releases: {error}. Open {RELEASES_PAGE_URL} to check manually.")
        })?;
    let status = response.status();
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        return Err(format!(
            "GitHub is rate limiting update checks. Try again later or open {RELEASES_PAGE_URL}."
        ));
    }
    if !status.is_success() {
        return Err(format!(
            "GitHub returned HTTP {} while checking for updates. Open {RELEASES_PAGE_URL} to check manually.",
            status.as_u16()
        ));
    }
    let body = response
        .text()
        .map_err(|error| format!("Could not read the GitHub release response: {error}"))?;
    Release::from_json(&body)
}

/// The result of one conditional `GET /releases/latest`. A `304 Not Modified` has no release
/// body, so [`LatestCheck::not_modified`] is true and [`LatestCheck::release`] is `None`.
#[derive(Clone, Debug)]
pub struct LatestCheck {
    pub release: Option<Release>,
    /// The response `ETag`, when GitHub supplied one.
    pub etag: Option<String>,
    pub not_modified: bool,
}

fn response_etag(response: &reqwest::blocking::Response) -> Option<String> {
    response
        .headers()
        .get(ETAG)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Fetch the latest public release with an optional `If-None-Match` validator. This is only
/// called from a worker thread. A `304 Not Modified` is reported as a distinct outcome instead
/// of an error and never parses a release body.
pub fn fetch_latest_conditional(etag: Option<&str>) -> Result<LatestCheck, String> {
    fetch_latest_at(LATEST_RELEASE_URL, etag)
}

fn fetch_latest_at(url: &str, etag: Option<&str>) -> Result<LatestCheck, String> {
    let client = http_client()?;
    let mut request = client
        .get(url)
        .header(ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(etag) = etag.map(str::trim).filter(|value| !value.is_empty()) {
        request = request.header(IF_NONE_MATCH, etag);
    }
    let response = request.send().map_err(|error| {
        format!(
            "Could not check GitHub Releases: {error}. Open {RELEASES_PAGE_URL} to check manually."
        )
    })?;
    let status = response.status();
    if status == StatusCode::NOT_MODIFIED {
        return Ok(LatestCheck {
            release: None,
            etag: response_etag(&response),
            not_modified: true,
        });
    }
    if status == StatusCode::FORBIDDEN || status == StatusCode::TOO_MANY_REQUESTS {
        return Err(format!(
            "GitHub is rate limiting update checks. Try again later or open {RELEASES_PAGE_URL}."
        ));
    }
    if !status.is_success() {
        return Err(format!(
            "GitHub returned HTTP {} while checking for updates. Open {RELEASES_PAGE_URL} to check manually.",
            status.as_u16()
        ));
    }
    let etag = response_etag(&response);
    let body = response
        .text()
        .map_err(|error| format!("Could not read the GitHub release response: {error}"))?;
    let release = Release::from_json(&body)?;
    Ok(LatestCheck {
        release: Some(release),
        etag,
        not_modified: false,
    })
}

/// Fetch the public release for one version, used once after a manual or external update to
/// show its release notes. This is only called from a worker thread.
pub fn fetch_release(version: &Version) -> Result<Release, String> {
    fetch_release_at(&release_tag_url(version))
}

/// A fully verified update unpacked in a private temporary directory.
#[derive(Clone, Debug)]
pub struct StagedUpdate {
    pub target: Target,
    /// The staged `DevBridge.app` directory or `DevBridge.exe`, depending on the target.
    pub staged_path: PathBuf,
    pub temp_dir: PathBuf,
}

impl StagedUpdate {
    /// Spawn a detached helper that replaces the running installation after this process exits.
    /// The returned [`Installer`] names the helper for diagnostics and tests.
    pub fn install(&self) -> Result<Installer, String> {
        match self.target {
            Target::MacOsArm64 => install_macos(self),
            Target::WindowsX64 => install_windows(self),
        }
    }
}

/// A helper process that has been started to install an update after the app quits. It exists as
/// an opaque marker for state transitions; normal rendering never inspects it because the app
/// quits immediately after installation starts.
#[derive(Clone, Debug)]
pub struct Installer;

/// Download the matching archive and checksum manifest, verify the hash and unpack the portable
/// build into a unique temporary directory. The caller owns the directory until installation (or
/// error), and the installer helper removes it after a successful swap.
pub fn download_and_stage(release: &Release) -> Result<StagedUpdate, String> {
    let target = Target::current().ok_or_else(Target::unsupported_message)?;
    let asset = select_asset(release, target)?;
    let temp_dir = unique_temp_dir()?;
    let result = (|| {
        let client = http_client()?;
        let zip_path = temp_dir.join(&asset.name);
        download_to(&client, &asset.browser_download_url, &zip_path)?;

        let sums_url = checksums_url(&asset.browser_download_url)?;
        let sums_path = temp_dir.join(SUMS_FILE);
        download_to(&client, &sums_url, &sums_path)?;
        let sums = fs::read_to_string(&sums_path)
            .map_err(|error| format!("Could not read {SUMS_FILE}: {error}"))?;
        let checksums = parse_checksums(&sums);
        verify_file_sha256(&zip_path, &asset.name, &checksums)?;

        extract_archive(target, &zip_path, &temp_dir)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&temp_dir);
    }
    result
}

/// Bounded plain-text release notes. Truncation never splits a UTF-8 character.
pub fn bounded_notes(body: &str) -> String {
    if body.chars().count() <= MAX_NOTES_CHARS {
        return body.to_string();
    }
    let mut notes: String = body.chars().take(MAX_NOTES_CHARS).collect();
    notes.push('…');
    notes
}

/// Parse standard `sha256sum` output. Lines may use one or two spaces and a leading `*` before
/// the filename. Malformed or duplicate entries are ignored; verification fails closed when the
/// requested file is missing.
pub fn parse_checksums(text: &str) -> HashMap<String, String> {
    let mut checksums = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(hash) = fields.next() else {
            continue;
        };
        let Some(name) = fields.next() else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        let name = name.trim_start_matches('*');
        if name.is_empty() || checksums.contains_key(name) {
            continue;
        }
        checksums.insert(name.to_string(), hash.to_ascii_lowercase());
    }
    checksums
}

/// Verify an in-memory payload against a parsed manifest.
#[cfg(test)]
pub(crate) fn verify_sha256(
    bytes: &[u8],
    filename: &str,
    checksums: &HashMap<String, String>,
) -> Result<(), String> {
    let Some(expected) = checksums.get(filename) else {
        return Err(format!(
            "{SUMS_FILE} does not list {filename}. Refusing to install an unverified download."
        ));
    };
    let actual = sha256_hex(bytes);
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(format!(
            "The downloaded {filename} did not match its SHA-256 checksum. The update was not installed."
        ))
    }
}

fn verify_file_sha256(
    path: &Path,
    filename: &str,
    checksums: &HashMap<String, String>,
) -> Result<(), String> {
    let Some(expected) = checksums.get(filename) else {
        return Err(format!(
            "{SUMS_FILE} does not list {filename}. Refusing to install an unverified download."
        ));
    };
    let actual = sha256_file(path)?;
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(format!(
            "The downloaded {filename} did not match its SHA-256 checksum. The update was not installed."
        ))
    }
}

#[cfg(test)]
fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

/// Lower-case hex for a digest or checksum, so `sha2`'s output type stays unformatted.
fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path)
        .map_err(|error| format!("Could not read the downloaded update: {error}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|error| format!("Could not read the downloaded update: {error}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn http_client() -> Result<Client, String> {
    Client::builder()
        .timeout(HTTP_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(USER_AGENT_VALUE)
        .build()
        .map_err(|error| format!("Could not prepare the update client: {error}"))
}

fn download_to(client: &Client, url: &str, path: &Path) -> Result<(), String> {
    let mut response = client
        .get(url)
        .header(ACCEPT, "application/octet-stream")
        .header(USER_AGENT, USER_AGENT_VALUE)
        .send()
        .map_err(|error| format!("Could not download the update: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "The update download failed with HTTP {}.",
            response.status().as_u16()
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_DOWNLOAD_BYTES)
    {
        return Err("The update download is larger than DevBridge accepts.".into());
    }
    let mut file =
        File::create(path).map_err(|error| format!("Could not save the update: {error}"))?;
    let mut limited = response.by_ref().take(MAX_DOWNLOAD_BYTES + 1);
    let copied = io::copy(&mut limited, &mut file)
        .map_err(|error| format!("Could not save the update: {error}"))?;
    file.flush()
        .map_err(|error| format!("Could not save the update: {error}"))?;
    if copied > MAX_DOWNLOAD_BYTES {
        let _ = fs::remove_file(path);
        return Err("The update download is larger than DevBridge accepts.".into());
    }
    Ok(())
}

fn checksums_url(asset_url: &str) -> Result<String, String> {
    let (base, _) = asset_url
        .rsplit_once('/')
        .ok_or_else(|| format!("The release asset URL is malformed. Open {RELEASES_PAGE_URL}."))?;
    Ok(format!("{base}/{SUMS_FILE}"))
}

fn unique_temp_dir() -> Result<PathBuf, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    for attempt in 0..100_u32 {
        let path = std::env::temp_dir().join(format!(
            "devbridge-update-{}-{stamp}-{attempt}",
            std::process::id()
        ));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "Could not create an update staging directory: {error}"
                ));
            }
        }
    }
    Err("Could not create a unique update staging directory.".into())
}

fn extract_archive(target: Target, zip: &Path, temp_dir: &Path) -> Result<StagedUpdate, String> {
    match target {
        Target::MacOsArm64 => extract_macos(zip, temp_dir),
        Target::WindowsX64 => extract_windows(zip, temp_dir),
    }
}

#[cfg(target_os = "macos")]
fn extract_macos(zip: &Path, temp_dir: &Path) -> Result<StagedUpdate, String> {
    let unpacked = temp_dir.join("unpacked");
    fs::create_dir(&unpacked)
        .map_err(|error| format!("Could not prepare the update archive: {error}"))?;
    let status = Command::new("/usr/bin/ditto")
        .arg("-x")
        .arg("-k")
        .arg(zip)
        .arg(&unpacked)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| format!("Could not extract the update archive: {error}"))?;
    if !status.success() {
        return Err("The update archive could not be extracted.".into());
    }

    let mut apps = Vec::new();
    let entries = fs::read_dir(&unpacked)
        .map_err(|error| format!("Could not inspect the update archive: {error}"))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("Could not inspect the update archive: {error}"))?;
        if entry.file_name() == "DevBridge.app"
            && entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false)
        {
            apps.push(entry.path());
        }
    }
    if apps.len() != 1 {
        return Err(format!(
            "The update archive must contain exactly one DevBridge.app at its root; found {}.",
            apps.len()
        ));
    }
    let app = apps.remove(0);
    let executable = app.join("Contents").join("MacOS").join("devbridge");
    if !executable.is_file() {
        return Err("The update is missing DevBridge.app/Contents/MacOS/devbridge.".into());
    }
    Ok(StagedUpdate {
        target: Target::MacOsArm64,
        staged_path: app,
        temp_dir: temp_dir.to_path_buf(),
    })
}

#[cfg(not(target_os = "macos"))]
fn extract_macos(_zip: &Path, _temp_dir: &Path) -> Result<StagedUpdate, String> {
    Err(Target::unsupported_message())
}

#[cfg(windows)]
fn extract_windows(zip: &Path, temp_dir: &Path) -> Result<StagedUpdate, String> {
    let unpacked = temp_dir.join("unpacked");
    fs::create_dir(&unpacked)
        .map_err(|error| format!("Could not prepare the update archive: {error}"))?;
    let mut command = Command::new("powershell");
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Expand-Archive -LiteralPath $env:DEBRIDGE_UPDATE_ZIP -DestinationPath $env:DEBRIDGE_UPDATE_STAGE -Force",
        ])
        .env("DEBRIDGE_UPDATE_ZIP", zip)
        .env("DEBRIDGE_UPDATE_STAGE", &unpacked)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000);
    let status = command
        .status()
        .map_err(|error| format!("Could not extract the update archive: {error}"))?;
    if !status.success() {
        return Err("The update archive could not be extracted.".into());
    }

    let executable = unpacked.join("DevBridge.exe");
    if !executable.is_file() {
        return Err("The update archive is missing DevBridge.exe at its root.".into());
    }
    Ok(StagedUpdate {
        target: Target::WindowsX64,
        staged_path: executable,
        temp_dir: temp_dir.to_path_buf(),
    })
}

#[cfg(not(windows))]
fn extract_windows(_zip: &Path, _temp_dir: &Path) -> Result<StagedUpdate, String> {
    Err(Target::unsupported_message())
}

#[cfg(any(target_os = "macos", test))]
fn macos_installer_script() -> &'static str {
    r#"#!/bin/sh
# DevBridge update helper: wait for the old process, stage beside the bundle, swap, reopen.
pid="$1"
target="$2"
staged="$3"
stage_dir="$4"
new="$target.new.$$"
old="$target.old.$$"

cleanup() {
  rm -rf "$stage_dir"
}

fail() {
  rm -rf "$new"
  cleanup
  exit 1
}

attempts=0
while kill -0 "$pid" 2>/dev/null; do
  attempts=$((attempts + 1))
  if [ "$attempts" -ge 600 ]; then
    break
  fi
  sleep 0.2
done
sleep 0.4

# Build the replacement beside the target on the same volume before touching the running app.
rm -rf "$new" "$old"
if ! /usr/bin/ditto "$staged" "$new"; then
  fail
fi
if [ ! -f "$new/Contents/MacOS/devbridge" ]; then
  fail
fi

# Move the existing bundle aside, then swap the new one in. Restore the old bundle when the
# final move fails so the current app is never left missing.
if [ -e "$target" ]; then
  if ! mv "$target" "$old"; then
    fail
  fi
fi
if ! mv "$new" "$target"; then
  if [ -e "$old" ]; then
    mv "$old" "$target" || true
  fi
  fail
fi
rm -rf "$old"
/usr/bin/xattr -dr com.apple.quarantine "$target" >/dev/null 2>&1 || true
if [ -x "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister" ]; then
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$target" >/dev/null 2>&1 || true
fi
/usr/bin/open -n "$target" >/dev/null 2>&1 || /usr/bin/open "$target" >/dev/null 2>&1 || true
cleanup
"#
}

#[cfg(target_os = "macos")]
fn install_macos(staged: &StagedUpdate) -> Result<Installer, String> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;

    let executable = std::env::current_exe()
        .map_err(|error| format!("Could not locate the running DevBridge app: {error}"))?;
    let bundle = app_bundle_for_exe(&executable).ok_or_else(|| {
        format!(
            "DevBridge is not running from a .app bundle, so it cannot replace itself automatically. Open {RELEASES_PAGE_URL} to install the update manually."
        )
    })?;
    let helper = staged.temp_dir.join("install-update.sh");
    let script = macos_installer_script();
    fs::write(&helper, script)
        .map_err(|error| format!("Could not write the update installer: {error}"))?;
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("Could not prepare the update installer: {error}"))?;

    let mut command = Command::new("/bin/sh");
    command
        .arg(&helper)
        .arg(std::process::id().to_string())
        .arg(&bundle)
        .arg(&staged.staged_path)
        .arg(&staged.temp_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Detach the helper from the app's process group so quitting does not take it down.
    command.process_group(0);
    command
        .spawn()
        .map_err(|error| format!("Could not start the update installer: {error}"))?;

    Ok(Installer)
}

#[cfg(not(target_os = "macos"))]
fn install_macos(_staged: &StagedUpdate) -> Result<Installer, String> {
    Err(Target::unsupported_message())
}

#[cfg(windows)]
fn install_windows(staged: &StagedUpdate) -> Result<Installer, String> {
    use std::os::windows::process::CommandExt;

    let executable = std::env::current_exe()
        .map_err(|error| format!("Could not locate the running DevBridge executable: {error}"))?;
    let helper = staged.temp_dir.join("install-update.ps1");
    let script = r#"param(
    [int]$ProcessId,
    [string]$Target,
    [string]$Staged,
    [string]$StageDir
)
$deadline = (Get-Date).AddSeconds(120)
while ((Get-Process -Id $ProcessId -ErrorAction SilentlyContinue) -and ((Get-Date) -lt $deadline)) {
    Start-Sleep -Milliseconds 200
}
$copied = $false
for ($attempt = 0; $attempt -lt 50; $attempt++) {
    try {
        Copy-Item -LiteralPath $Staged -Destination $Target -Force -ErrorAction Stop
        $copied = $true
        break
    } catch {
        Start-Sleep -Milliseconds 200
    }
}
if ($copied) {
    try { Start-Process -FilePath $Target } catch {}
}
Remove-Item -LiteralPath $StageDir -Recurse -Force -ErrorAction SilentlyContinue
"#;
    fs::write(&helper, script)
        .map_err(|error| format!("Could not write the update installer: {error}"))?;

    let mut command = Command::new("powershell");
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&helper)
        .arg("-ProcessId")
        .arg(std::process::id().to_string())
        .arg("-Target")
        .arg(&executable)
        .arg("-Staged")
        .arg(&staged.staged_path)
        .arg("-StageDir")
        .arg(&staged.temp_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000);
    command
        .spawn()
        .map_err(|error| format!("Could not start the update installer: {error}"))?;

    Ok(Installer)
}

#[cfg(not(windows))]
fn install_windows(_staged: &StagedUpdate) -> Result<Installer, String> {
    Err(Target::unsupported_message())
}

/// The `.app` bundle containing a macOS executable at `<bundle>/Contents/MacOS/<binary>`.
#[cfg(any(target_os = "macos", test))]
fn app_bundle_for_exe(executable: &Path) -> Option<PathBuf> {
    let macos = executable.parent()?;
    if macos.file_name()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    let bundle = contents.parent()?;
    let name = bundle.file_name()?.to_str()?;
    name.ends_with(".app").then(|| bundle.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release_json() -> &'static str {
        r###"{
            "tag_name": "v1.4.0",
            "name": "DevBridge 1.4.0",
            "body": "## Changes\n\n- Faster sync\n- Fix login",
            "html_url": "https://github.com/trojanmartin/DevBridge/releases/tag/v1.4.0",
            "published_at": "2026-12-01T10:00:00Z",
            "assets": [
                {
                    "name": "DevBridge-1.4.0-macos-arm64.zip",
                    "browser_download_url": "https://github.com/trojanmartin/DevBridge/releases/download/v1.4.0/DevBridge-1.4.0-macos-arm64.zip",
                    "size": 123456
                },
                {
                    "name": "DevBridge-1.4.0-windows-x64.zip",
                    "browser_download_url": "https://github.com/trojanmartin/DevBridge/releases/download/v1.4.0/DevBridge-1.4.0-windows-x64.zip",
                    "size": 234567
                }
            ]
        }"###
    }

    #[test]
    fn versions_accept_v_prefix_and_one_to_three_components() {
        assert_eq!(Version::parse("1").unwrap().to_string(), "1.0.0");
        assert_eq!(Version::parse("v1.2").unwrap().to_string(), "1.2.0");
        assert_eq!(Version::parse("V1.2.3").unwrap().to_string(), "1.2.3");
        assert_eq!(
            Version::parse("v1.2.3-beta.2+build.9").unwrap().to_string(),
            "1.2.3-beta.2"
        );
        assert_eq!(
            Version::parse("1.2").unwrap(),
            Version::parse("1.2.0").unwrap()
        );
        for invalid in [
            "",
            "v",
            "1.2.3.4",
            "1..2",
            "1.2.x",
            "-1.2.3",
            "1.2.3-",
            "1.2.3-beta..1",
            "1.2.3+bad build",
            "1.2.3+",
            "release-1.2",
        ] {
            assert!(
                Version::parse(invalid).is_none(),
                "{invalid:?} must be rejected"
            );
        }
    }

    #[test]
    fn versions_compare_stables_and_prereleases_safely() {
        let version = |value: &str| Version::parse(value).expect("valid test version");
        assert!(version("0.9.9") < version("1.0.0"));
        assert!(version("1.2.3") < version("1.3.0"));
        assert!(version("1.2.3") < version("1.10.0"));
        assert!(version("1.2.3") > version("1.2.3-rc.1"));
        assert!(version("1.2.3-beta.2") < version("1.2.3-beta.10"));
        assert!(version("1.2.3-beta.2") < version("1.2.3-rc.1"));
        assert!(version("1.2.3-1") < version("1.2.3-alpha"));
        assert_eq!(version("1.2.3+one"), version("1.2.3+two"));
        assert_eq!(version("1.2.3+build-pre"), version("1.2.3"));
        assert_eq!(version("v1.2.3"), version("1.2.3"));
    }

    #[test]
    fn release_json_parses_notes_and_assets() {
        let release = Release::from_json(release_json()).expect("release JSON");
        assert_eq!(release.tag_name, "v1.4.0");
        assert_eq!(
            release.published_at.as_deref(),
            Some("2026-12-01T10:00:00Z")
        );
        assert_eq!(release.assets.len(), 2);
        assert_eq!(release.assets[0].size, 123_456);
        assert_eq!(release.version().expect("version").to_string(), "1.4.0");
        assert!(release.notes().contains("Faster sync"));
        assert!(Release::from_json("not json").is_err());

        let invalid = Release {
            tag_name: "nightly".into(),
            ..release
        };
        assert!(invalid.version().is_err());
    }

    #[test]
    fn release_round_trips_for_pending_update_notes_and_builds_tag_url() {
        let release = Release::from_json(release_json()).expect("release JSON");
        let encoded = serde_json::to_string(&release).expect("serialize release");
        let decoded = Release::from_json(&encoded).expect("deserialize release");
        assert_eq!(decoded.tag_name, release.tag_name);
        assert_eq!(decoded.notes(), release.notes());
        assert_eq!(decoded.html_url, release.html_url);
        assert_eq!(decoded.assets.len(), release.assets.len());
        assert_eq!(
            release_tag_url(&Version::parse("1.4.0").expect("version")),
            "https://api.github.com/repos/trojanmartin/DevBridge/releases/tags/v1.4.0"
        );
    }

    #[test]
    fn asset_selection_matches_platform_and_fails_closed() {
        let release = Release::from_json(release_json()).expect("release JSON");
        let mac = select_asset(&release, Target::MacOsArm64).expect("mac asset");
        assert_eq!(mac.name, "DevBridge-1.4.0-macos-arm64.zip");
        let windows = select_asset(&release, Target::WindowsX64).expect("windows asset");
        assert_eq!(windows.name, "DevBridge-1.4.0-windows-x64.zip");

        let missing = Release {
            assets: Vec::new(),
            ..release
        };
        let error = select_asset(&missing, Target::MacOsArm64).expect_err("missing asset");
        assert!(error.contains("DevBridge-1.4.0-macos-arm64.zip"));
        assert!(error.contains(RELEASES_PAGE_URL));
        assert!(Target::unsupported_message().contains(RELEASES_PAGE_URL));
    }

    #[test]
    fn checksum_manifest_parses_and_mismatches_fail_closed() {
        let hello = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        let manifest = format!(
            "# generated by the release workflow\n{hello}  DevBridge-1.4.0-macos-arm64.zip\n{hello} *DevBridge-1.4.0-windows-x64.zip\nnot-a-hash  ignored.zip\n"
        );
        let checksums = parse_checksums(&manifest);
        assert_eq!(
            checksums
                .get("DevBridge-1.4.0-macos-arm64.zip")
                .map(String::as_str),
            Some(hello)
        );
        assert_eq!(
            checksums
                .get("DevBridge-1.4.0-windows-x64.zip")
                .map(String::as_str),
            Some(hello)
        );
        assert!(!checksums.contains_key("ignored.zip"));

        verify_sha256(b"hello", "DevBridge-1.4.0-macos-arm64.zip", &checksums)
            .expect("matching checksum");
        let error = verify_sha256(b"tampered", "DevBridge-1.4.0-macos-arm64.zip", &checksums)
            .expect_err("mismatch");
        assert!(error.contains("did not match"));
        let error = verify_sha256(b"hello", "unlisted.zip", &checksums).expect_err("missing");
        assert!(error.contains(SUMS_FILE));
        assert!(error.contains("unlisted.zip"));
    }

    #[test]
    fn checksum_url_is_next_to_the_asset() {
        let url = "https://github.com/trojanmartin/DevBridge/releases/download/v1.4.0/DevBridge-1.4.0-macos-arm64.zip";
        assert_eq!(
            checksums_url(url).expect("sums URL"),
            "https://github.com/trojanmartin/DevBridge/releases/download/v1.4.0/SHA256SUMS.txt"
        );
        assert!(checksums_url("not-a-url").is_err());
    }

    #[test]
    fn release_notes_are_bounded_without_splitting_utf8() {
        assert_eq!(bounded_notes("Short notes"), "Short notes");
        let long = format!("{}é", "a".repeat(MAX_NOTES_CHARS));
        let bounded = bounded_notes(&long);
        assert_eq!(bounded.chars().count(), MAX_NOTES_CHARS + 1);
        assert!(bounded.ends_with('…'));
        assert_eq!(
            bounded.chars().filter(|ch| *ch == 'a').count(),
            MAX_NOTES_CHARS
        );
    }

    #[test]
    fn mac_bundle_detection_accepts_beta_and_rejects_bare_binaries() {
        assert_eq!(
            app_bundle_for_exe(Path::new(
                "/Users/me/Applications/DevBridge Beta.app/Contents/MacOS/devbridge"
            )),
            Some(PathBuf::from("/Users/me/Applications/DevBridge Beta.app"))
        );
        assert_eq!(
            app_bundle_for_exe(Path::new(
                "/Applications/DevBridge.app/Contents/MacOS/devbridge"
            )),
            Some(PathBuf::from("/Applications/DevBridge.app"))
        );
        assert!(app_bundle_for_exe(Path::new("/usr/local/bin/devbridge")).is_none());
        assert!(
            app_bundle_for_exe(Path::new(
                "/Applications/DevBridge.app/Contents/MacOS/other"
            ))
            .is_some(),
            "the binary name is verified separately from the bundle layout"
        );
    }

    fn spawn_latest_stub(
        responses: Vec<(u16, Option<&'static str>, String)>,
    ) -> (String, std::thread::JoinHandle<Vec<Option<String>>>) {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub server");
        let address = listener.local_addr().expect("stub address");
        let handle = std::thread::spawn(move || {
            let mut seen_validators = Vec::new();
            for (status, etag, body) in responses {
                let (stream, _) = listener.accept().expect("accept stub request");
                let mut reader = BufReader::new(stream.try_clone().expect("clone stub stream"));
                let mut request_line = String::new();
                reader.read_line(&mut request_line).expect("request line");
                let mut validator = None;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).expect("request header") == 0 {
                        break;
                    }
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("if-none-match")
                    {
                        validator = Some(value.trim().to_string());
                    }
                }
                seen_validators.push(validator);
                let reason = match status {
                    200 => "OK",
                    304 => "Not Modified",
                    _ => "Error",
                };
                let etag_header = etag
                    .map(|value| format!("ETag: {value}\r\n"))
                    .unwrap_or_default();
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n{etag_header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let mut stream = stream;
                stream
                    .write_all(response.as_bytes())
                    .expect("write stub response");
                stream.flush().ok();
            }
            seen_validators
        });
        (
            format!("http://{address}/repos/trojanmartin/DevBridge/releases/latest"),
            handle,
        )
    }

    #[test]
    fn conditional_latest_check_handles_200_304_and_changed_etag() {
        let newest_json = release_json().replace("1.4.0", "1.5.0");
        let (url, handle) = spawn_latest_stub(vec![
            (200, Some("\"etag-one\""), release_json().to_string()),
            (304, Some("\"etag-one\""), String::new()),
            (200, Some("\"etag-two\""), newest_json),
        ]);

        let first = fetch_latest_at(&url, None).expect("first check");
        assert!(!first.not_modified);
        assert_eq!(first.etag.as_deref(), Some("\"etag-one\""));
        assert_eq!(
            first.release.expect("release").tag_name,
            "v1.4.0",
            "a 200 response stores the etag and parses the release"
        );

        let second = fetch_latest_at(&url, first.etag.as_deref()).expect("revalidated check");
        assert!(
            second.not_modified,
            "304 is a distinct outcome, not an error"
        );
        assert_eq!(second.etag.as_deref(), Some("\"etag-one\""));
        assert!(
            second.release.is_none(),
            "a 304 response must not re-parse a release"
        );

        let third = fetch_latest_at(&url, second.etag.as_deref()).expect("changed release check");
        assert!(!third.not_modified);
        assert_eq!(third.etag.as_deref(), Some("\"etag-two\""));
        assert_eq!(
            third.release.expect("release").tag_name,
            "v1.5.0",
            "a 200 after a 304 parses the changed release"
        );

        let requests = handle.join().expect("stub thread");
        assert_eq!(
            requests,
            vec![
                None,
                Some("\"etag-one\"".to_string()),
                Some("\"etag-one\"".to_string())
            ],
            "the first check sends no validator; later checks send the stored etag"
        );
    }

    #[test]
    fn fetch_release_at_still_parses_tagged_release_without_conditional_headers() {
        let (url, handle) =
            spawn_latest_stub(vec![(200, Some("\"tag-etag\""), release_json().into())]);
        let release = fetch_release_at(&url).expect("tagged release");
        assert_eq!(release.tag_name, "v1.4.0");
        let requests = handle.join().expect("stub thread");
        assert_eq!(requests, vec![None]);
    }

    #[test]
    fn macos_installer_script_stages_before_swapping_and_can_restore_the_old_bundle() {
        let script = macos_installer_script();
        let copy = script
            .find("/usr/bin/ditto \"$staged\" \"$new\"")
            .expect("staged copy");
        let backup = script.find("mv \"$target\" \"$old\"").expect("backup move");
        let install = script
            .find("mv \"$new\" \"$target\"")
            .expect("install move");
        let remove_backup = script.find("rm -rf \"$old\"").expect("backup cleanup");
        assert!(
            copy < backup && backup < install && install < remove_backup,
            "the copy must finish before the old bundle is moved, and the backup is removed only after the swap"
        );
        assert!(
            script.contains("mv \"$old\" \"$target\""),
            "a failed swap restores the previous bundle"
        );
        assert!(
            !script.contains("rm -rf \"$target\""),
            "the running target is never removed before a replacement is ready"
        );
        assert!(script.contains("/usr/bin/xattr -dr com.apple.quarantine \"$target\""));
        assert!(script.contains("lsregister -f \"$target\""));
        assert!(script.contains("/usr/bin/open -n \"$target\""));
    }
}
