//! Link routing from other apps.
//!
//! On macOS this is [Finicky](https://finicky.dev): once it is the default browser it rewrites
//! Azure DevOps pull-request, pipeline-run and repository links to `devbridge://open?url=...`
//! and sends everything else to the browser that was the default before DevBridge enabled
//! routing. This module owns detection, the managed Finicky config, installation and the safe
//! disable path.
//!
//! The user's own Finicky config is never overwritten. When one exists without the DevBridge
//! rules, setup stops and returns a snippet for the user to merge.
//!
//! On Windows [Browser Picker](https://github.com/mortenn/BrowserPicker) is the router. DevBridge
//! registers the `devbridge://` scheme for the current user (`HKCU\Software\Classes\devbridge`),
//! downloads the self-contained portable build from GitHub Releases into its own per-user folder,
//! verifies GitHub's SHA-256 digest, and shows the program path a Browser Picker rule needs.
//! Browser Picker appends the link to that program itself, so unlike a Browser Tamer command there
//! is no `%url%` placeholder. Windows hands the raw Azure DevOps URL (or a `devbridge://` link) to
//! a new DevBridge process as a launch argument, which Rune delivers to `App::on_open_url`.
//!
//! DevBridge may add itself and its precise Azure DevOps link rule to the settings file of the
//! portable Browser Picker it downloaded. A Browser Picker installed elsewhere is left untouched,
//! and DevBridge never writes credentials into Browser Picker's settings.
//!
//! Only the platform-neutral stubs are reachable on other builds; the Finicky and Browser Picker
//! helpers below are intentionally platform-specific.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::path::{Path, PathBuf};

#[cfg(windows)]
use reqwest::blocking::Client;
#[cfg(windows)]
use reqwest::header::ACCEPT;
#[cfg(windows)]
use sha2::{Digest, Sha256};
#[cfg(windows)]
use std::io::{Read, Write};

pub const FINICKY_BUNDLE_ID: &str = "se.johnste.finicky";
pub const CONFIG_FILE: &str = ".finicky.js";
pub const MANAGED_MARKER: &str = "// Managed by DevBridge";

/// Browser Picker's downloads page.
pub const BROWSER_PICKER_URL: &str = "https://github.com/mortenn/BrowserPicker/releases/latest";
/// The one Browser Picker rule DevBridge manages. It mirrors the macOS Finicky matcher: only
/// Azure DevOps pull request, pipeline-run and repository URLs, or Microsoft SafeLinks/Teams
/// wrappers whose `url` parameter targets Azure DevOps, never a `?devbridge=web` direct link.
/// DevBridge's deep-link parser unwraps the SafeLinks URL after Browser Picker hands it over.
/// Every other URL goes to the fallback browser.
pub const BROWSER_PICKER_RULE: &str = r"(?i)^https?://(?:(?:dev\.azure\.com|[^/]+\.visualstudio\.com)/(?!.*[?&]devbridge=web(?:[&#]|$))(?:(?:.*?/)?_git/[^/]+/pullrequest/\d+/?(?:[?#].*)?|(?:.*?/)?_build(?:/results)?/?\?[^#]*\bbuildId=[^&#]*(?:[&#].*)?|(?:.*?/)?_git/[^/]+/?(?:[?#].*)?)|(?:teams\.public\.onecdn\.static\.microsoft|statics\.teams\.cdn\.office\.net|[^/]+\.safelinks\.protection\.outlook\.com)(?:/[^?#]*)?\?(?:[^#]*&)?url=[^&#]*(?:dev\.azure\.com|visualstudio\.com)[^&#]*(?:[&#].*)?)$";
/// The direct-link-only rule written by earlier DevBridge versions. Startup refresh replaces it.
#[cfg_attr(not(windows), allow(dead_code))]
const LEGACY_BROWSER_PICKER_RULE: &str = r"(?i)^https?://(?:dev\.azure\.com|[^/]+\.visualstudio\.com)/(?!.*[?&]devbridge=web(?:[&#]|$))(?:(?:.*?/)?_git/[^/]+/pullrequest/\d+/?(?:[?#].*)?|(?:.*?/)?_build(?:/results)?/?\?[^#]*\bbuildId=[^&#]*(?:[&#].*)?|(?:.*?/)?_git/[^/]+/?(?:[?#].*)?)$";
/// The public release API used to locate and verify the self-contained portable build.
#[cfg(windows)]
const BROWSER_PICKER_RELEASE_API: &str =
    "https://api.github.com/repos/mortenn/BrowserPicker/releases/latest";
#[cfg(windows)]
const BROWSER_PICKER_ASSET: &str = "Portable.zip";
#[cfg(windows)]
const BROWSER_PICKER_MAX_BYTES: u64 = 200 * 1024 * 1024;
#[cfg(windows)]
const BROWSER_PICKER_SETTINGS_SCHEMA: &str = "https://cdn.jsdelivr.net/gh/mortenn/BrowserPicker@main/schemas/browserpicker-settings.schema.json";
#[cfg(windows)]
const BROWSER_PICKER_BROWSER_ID: &str = "DevBridge";

/// The scheme both routers hand back to DevBridge.
#[cfg(windows)]
pub const DEVBRIDGE_SCHEME: &str = "devbridge";

/// The per-user registry class Windows stores the scheme under.
#[cfg(windows)]
const SCHEME_KEY: &str = r"Software\Classes\devbridge";

const FALLBACK_BROWSER: &str = "com.apple.Safari";
const BREW_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);
#[cfg(windows)]
const ROUTER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Whether this build can route links from other apps and has a supported router.
pub fn supported() -> bool {
    cfg!(any(target_os = "macos", windows))
}

/// The router DevBridge configures on this platform.
#[cfg_attr(not(test), allow(dead_code))]
pub fn router_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Finicky"
    } else if cfg!(windows) {
        "Browser Picker"
    } else {
        "link routing"
    }
}

/// Where the user installs the router.
#[cfg_attr(not(test), allow(dead_code))]
pub fn router_url() -> &'static str {
    if cfg!(target_os = "macos") {
        "https://finicky.dev"
    } else {
        BROWSER_PICKER_URL
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConfigState {
    /// The active Finicky config does not exist.
    #[default]
    Missing,
    /// The active file starts with [`MANAGED_MARKER`].
    Managed,
    /// A user file already contains a DevBridge rewrite.
    UserConfigured,
    /// A user file exists without DevBridge rules; setup must not overwrite it.
    UserOther,
}

impl ConfigState {
    pub fn label(self) -> &'static str {
        match self {
            ConfigState::Missing => "Not configured",
            ConfigState::Managed => "Managed by DevBridge",
            ConfigState::UserConfigured => "Existing config includes DevBridge",
            ConfigState::UserOther => "Existing config needs a manual merge",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeepLinkStatus {
    pub supported: bool,
    pub brew: Option<PathBuf>,
    pub finicky_app: Option<PathBuf>,
    pub config_path: Option<PathBuf>,
    pub config_state: ConfigState,
    pub default_browser: Option<String>,
    pub default_browser_name: String,
    pub finicky_default: bool,
    pub devbridge_bundle_id: Option<String>,
    pub app_bundle: Option<PathBuf>,
    /// Windows: `HKCU\Software\Classes\devbridge` points at this executable.
    pub scheme_registered: bool,
    /// Windows: the Browser Picker executable, when installed.
    pub browser_picker: Option<PathBuf>,
    /// Windows: the detected Browser Picker is DevBridge's managed portable copy.
    pub browser_picker_managed: bool,
    /// Windows: that managed copy already has the DevBridge browser and Azure DevOps link rule.
    pub browser_picker_configured: bool,
    /// Windows: the fallback browser configured in the managed Browser Picker, when known.
    pub browser_picker_fallback: Option<String>,
    /// Windows: Browser Picker is the default `https` handler.
    pub browser_picker_default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupOutcome {
    /// Finicky is installed and configured. `fallback_browser` is the bundle id stored for a
    /// later re-setup or disable.
    Ready {
        status: DeepLinkStatus,
        fallback_browser: Option<String>,
    },
    /// Finicky already has a config without DevBridge rules; the user must merge the snippet.
    ManualConfig {
        status: DeepLinkStatus,
        snippet: String,
        path: PathBuf,
    },
}

/// Detect Homebrew, Finicky, the managed config and the current default browser. Never mutates
/// anything and never contacts the network.
pub fn probe() -> DeepLinkStatus {
    #[cfg(target_os = "macos")]
    {
        probe_macos()
    }
    #[cfg(windows)]
    {
        probe_windows()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        DeepLinkStatus::default()
    }
}

/// Install Finicky when needed, write the managed config, register `devbridge://`, and open
/// Finicky. `fallback_browser` is the bundle id saved from an earlier setup; when absent, the
/// current default browser is used. On Windows, register `devbridge://` for the current user.
pub fn setup(fallback_browser: Option<&str>) -> Result<SetupOutcome, String> {
    #[cfg(target_os = "macos")]
    {
        setup_macos(fallback_browser)
    }
    #[cfg(windows)]
    {
        setup_windows(fallback_browser)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = fallback_browser;
        Err("Link routing is available on macOS and Windows only.".into())
    }
}

/// Refresh DevBridge's managed Windows Browser Picker settings on app startup so an existing
/// install picks up newer matching rules without the user re-running Links setup. Local file work
/// only: missing or user-owned Browser Picker installs are left untouched. No-op elsewhere.
pub fn refresh_managed_browser_picker() -> Result<bool, String> {
    #[cfg(windows)]
    {
        configure_managed_browser_picker()
    }
    #[cfg(not(windows))]
    {
        Ok(false)
    }
}

/// Stop routing. On macOS, if Finicky is still the default browser, rewrite the managed config as
/// a pass-through so every link keeps opening in the fallback browser instead of disappearing; a
/// user-owned config is never changed. On Windows, remove the per-user `devbridge://` scheme.
pub fn disable(fallback_browser: Option<&str>) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        disable_macos(fallback_browser)
    }
    #[cfg(windows)]
    {
        let _ = fallback_browser;
        disable_windows()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = fallback_browser;
        Ok(())
    }
}

/// The full managed config that DevBridge owns.
pub fn config_script(fallback_browser: &str, devbridge_bundle_id: &str) -> String {
    config_script_with(
        &format!(
            "{MANAGED_MARKER}. Turn off \"Open links in DevBridge\" in Settings to stop routing."
        ),
        fallback_browser,
        devbridge_bundle_id,
    )
}

/// Rules for an existing user-owned Finicky config. Deliberately lacks the managed marker so a
/// later setup cannot mistake the merged file for one DevBridge owns.
pub fn manual_config_snippet(fallback_browser: &str, devbridge_bundle_id: &str) -> String {
    config_script_with(
        "// DevBridge Finicky rules. Merge these into your config or save this as a complete config.",
        fallback_browser,
        devbridge_bundle_id,
    )
}

fn config_script_with(header: &str, fallback_browser: &str, devbridge_bundle_id: &str) -> String {
    let fallback = js_string(fallback_browser);
    let devbridge = js_string(devbridge_bundle_id);
    format!(
        r#"{header}
const DEVBRIDGE = {{ name: {devbridge}, appType: "bundleId" }};
const BROWSER = {{ name: {fallback}, appType: "bundleId" }};

// Finicky 4.2 passes a URL instance as the first argument. Older configs passed an object with
// a `url` property; accepting both keeps this config portable without reading the deprecated
// property from a URL instance.
const asUrl = (value) => {{
  if (value && typeof value.hostname === "string") return value;
  if (value && value.url != null) return new URL(value.url);
  return new URL(String(value));
}};

const isAdoHost = (host) =>
  host === "dev.azure.com" || host.endsWith(".visualstudio.com");
const isPullRequest = (pathname) => /\/_git\/[^/]+\/pullrequest\/\d+\/?$/.test(pathname);
const isPipelineRun = (url) =>
  /\/_build(\/results)?\/?$/.test(url.pathname) && url.searchParams.has("buildId");
const isRepository = (pathname) => /\/_git\/[^/]+\/?$/.test(pathname);
const isSafelinksWrapper = (url) =>
  url.hostname === "teams.public.onecdn.static.microsoft" ||
  url.hostname === "statics.teams.cdn.office.net" ||
  url.hostname.endsWith(".safelinks.protection.outlook.com") ||
  url.pathname.toLowerCase().includes("safelink");
const forceBrowser = (url) =>
  (url.searchParams.get("devbridge") || "").toLowerCase() === "web";

const adoLink = (url, depth = 0) => {{
  if (depth > 4 || forceBrowser(url)) return null;
  if (
    isAdoHost(url.hostname) &&
    (isPullRequest(url.pathname) || isPipelineRun(url) || isRepository(url.pathname))
  ) {{
    return url;
  }}
  if (isSafelinksWrapper(url)) {{
    const wrapped = url.searchParams.get("url");
    if (wrapped) {{
      try {{
        const inner = adoLink(new URL(wrapped), depth + 1);
        if (inner) return inner;
      }} catch (_) {{}}
    }}
  }}
  return null;
}};

export default {{
  defaultBrowser: BROWSER,
  rewrite: [
    {{
      match: (value) => {{
        try {{
          return adoLink(asUrl(value)) !== null;
        }} catch (_) {{
          return false;
        }}
      }},
      url: (value) => {{
        const url = asUrl(value);
        const target = adoLink(url) || url;
        return `devbridge://open?url=${{encodeURIComponent(target.toString())}}`;
      }},
    }},
  ],
  handlers: [
    {{
      match: (value) => {{
        try {{
          return asUrl(value).protocol === "devbridge:";
        }} catch (_) {{
          return false;
        }}
      }},
      browser: DEVBRIDGE,
    }},
  ],
}};
"#
    )
}

/// A managed config that only forwards links to `fallback_browser`, used when routing is
/// disabled while Finicky is still the default browser.
pub fn passthrough_script(fallback_browser: &str) -> String {
    format!(
        r#"{MANAGED_MARKER}. Link routing is off; Finicky forwards every link to the fallback browser.
export default {{
  defaultBrowser: {{ name: {}, appType: "bundleId" }},
}};
"#,
        js_string(fallback_browser)
    )
}

pub fn config_state(path: &Path) -> ConfigState {
    if !path.exists() {
        return ConfigState::Missing;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return ConfigState::UserOther;
    };
    if text.trim_start().starts_with(MANAGED_MARKER) {
        ConfigState::Managed
    } else if text.contains("devbridge://open") {
        ConfigState::UserConfigured
    } else {
        ConfigState::UserOther
    }
}

/// Ask Launch Services to activate the running DevBridge bundle. Rune's window focus does not
/// reliably take activation from another app on macOS 26/27, and `open -b` is the supported
/// application-level activation path.
pub fn activate_app() {
    #[cfg(target_os = "macos")]
    if let Some(bundle) = current_bundle_id() {
        let _ = std::process::Command::new("/usr/bin/open")
            .args(["-b", &bundle])
            .spawn();
    }
}

#[cfg(windows)]
fn probe_windows() -> DeepLinkStatus {
    let default_prog_id = default_browser_prog_id();
    let default_browser_name = default_prog_id
        .as_deref()
        .map(|prog_id| {
            browser_name_for_prog_id(prog_id)
                .map(str::to_string)
                .unwrap_or_else(|| prog_id.to_string())
        })
        .unwrap_or_else(|| "Unknown".into());
    let browser_picker = find_browser_picker();
    let browser_picker_managed = browser_picker
        .as_deref()
        .zip(managed_browser_picker_path().as_deref())
        .is_some_and(|(detected, managed)| paths_equal(detected, managed));
    DeepLinkStatus {
        supported: true,
        scheme_registered: scheme_registered(),
        browser_picker,
        browser_picker_managed,
        browser_picker_configured: browser_picker_managed && managed_browser_picker_configured(),
        browser_picker_fallback: if browser_picker_managed {
            managed_browser_picker_fallback()
        } else {
            None
        },
        browser_picker_default: default_prog_id
            .as_deref()
            .is_some_and(is_browser_picker_prog_id),
        default_browser_name,
        ..DeepLinkStatus::default()
    }
}

/// Register `devbridge://` for the current user, configure the managed portable Browser Picker,
/// and make sure the program is available.
#[cfg(windows)]
fn setup_windows(_fallback_browser: Option<&str>) -> Result<SetupOutcome, String> {
    if find_browser_picker().is_none() {
        install_browser_picker()?;
    }
    let _ = configure_managed_browser_picker();
    register_scheme()?;
    Ok(SetupOutcome::Ready {
        status: probe_windows(),
        fallback_browser: None,
    })
}

#[cfg(windows)]
fn disable_windows() -> Result<(), String> {
    use windows_registry::CURRENT_USER;
    // A missing key means routing was never registered (or already removed).
    if CURRENT_USER.open(SCHEME_KEY).is_err() {
        return Ok(());
    }
    CURRENT_USER
        .remove_tree(SCHEME_KEY)
        .map_err(|error| format!("Could not remove the devbridge:// scheme: {error}"))
}

/// The program path to add as a browser in Browser Picker. Browser Picker appends the URL itself,
/// so this is just the executable with no quoting and no `%url%` placeholder.
pub fn browser_picker_command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.display().to_string())
}

/// A verified Browser Picker portable release asset.
#[cfg(windows)]
#[derive(Debug, PartialEq, Eq)]
struct PortableRelease {
    tag: String,
    url: String,
    sha256: String,
}

/// Download and install the self-contained Browser Picker portable build for the current user.
/// Explicit user action only; runs off the UI thread. The release's SHA-256 digest from the GitHub
/// API is verified before extraction, so DevBridge never unpacks an unverified archive. The
/// portable build needs no .NET runtime and registers itself with Windows when it first starts.
#[cfg(windows)]
pub fn install_browser_picker() -> Result<(), String> {
    if find_browser_picker().is_some() {
        let _ = configure_managed_browser_picker();
        return Ok(());
    }
    let dir = browser_picker_install_dir()?;
    let parent = dir
        .parent()
        .ok_or_else(|| "Could not locate the Browser Picker install folder.".to_string())?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("Could not prepare {}: {error}", parent.display()))?;
    let stamp = unique_stamp();
    let staging = parent.join(format!(".BrowserPicker-stage-{stamp}"));
    let zip = parent.join(format!(".BrowserPicker-{stamp}.zip"));
    let result = (|| {
        let client = browser_picker_client()?;
        let release = fetch_portable_release(&client)?;
        download_portable(&client, &release, &zip)?;
        extract_portable(&zip, &staging)?;
        if !staging.join("BrowserPicker.exe").is_file() {
            return Err(format!(
                "The Browser Picker {} download did not contain BrowserPicker.exe. Download it \
                 manually from {BROWSER_PICKER_URL}.",
                release.tag
            ));
        }
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|error| {
                format!(
                    "Could not replace {}: {error}. Close Browser Picker and retry.",
                    dir.display()
                )
            })?;
        }
        std::fs::rename(&staging, &dir)
            .map_err(|error| format!("Could not install Browser Picker: {error}"))?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&zip);
    let _ = std::fs::remove_dir_all(&staging);
    result?;
    if find_browser_picker().is_none() {
        return Err(format!(
            "Browser Picker was installed, but DevBridge could not find BrowserPicker.exe. \
             Download it manually from {BROWSER_PICKER_URL} and set DEBRIDGE_BROWSER_PICKER to its \
             BrowserPicker.exe."
        ));
    }
    let _ = configure_managed_browser_picker();
    Ok(())
}

#[cfg(not(windows))]
pub fn install_browser_picker() -> Result<(), String> {
    Err("Browser Picker is installed on Windows only.".into())
}

/// `%LOCALAPPDATA%\DevBridge\BrowserPicker`, owned by DevBridge so updates and removal stay
/// per-user and never need elevation or the .NET runtime.
#[cfg(windows)]
fn browser_picker_install_dir() -> Result<PathBuf, String> {
    let local = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            "LOCALAPPDATA is not set, so DevBridge cannot install Browser Picker for this user."
                .to_string()
        })?;
    Ok(PathBuf::from(local).join("DevBridge").join("BrowserPicker"))
}

/// The portable BrowserPicker.exe DevBridge downloaded, when it is present.
#[cfg(windows)]
fn managed_browser_picker_path() -> Option<PathBuf> {
    let exe = browser_picker_install_dir().ok()?.join("BrowserPicker.exe");
    exe.is_file().then_some(exe)
}

/// Whether the managed portable copy already contains the DevBridge browser and both Azure DevOps
/// rules. Only this copy is ever configured automatically; installs elsewhere stay user-managed.
#[cfg(windows)]
fn managed_browser_picker_configured() -> bool {
    let Some(exe) = managed_browser_picker_path() else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(exe.with_file_name("settings.json")) else {
        return false;
    };
    browser_picker_settings_configured(&text)
}

/// The fallback browser name from the managed Browser Picker settings, when a Default rule exists.
#[cfg(windows)]
fn managed_browser_picker_fallback() -> Option<String> {
    let exe = managed_browser_picker_path()?;
    let text = std::fs::read_to_string(exe.with_file_name("settings.json")).ok()?;
    browser_picker_settings_fallback(&text)
}

/// The browser that handled `https` before BrowserPicker was made the default. Browser Picker
/// identifies detected browsers by their well-known display name, so map the ProgId and keep the
/// executable from the registry for the entry DevBridge adds.
#[cfg(windows)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct FallbackBrowser {
    id: String,
    name: String,
    command: String,
}

#[cfg(windows)]
fn previous_default_browser() -> Option<FallbackBrowser> {
    let prog_id = default_browser_prog_id()?;
    if is_browser_picker_prog_id(&prog_id) {
        return None;
    }
    let command = prog_id_command(&prog_id)?;
    let (id, name) = browser_picker_fallback_identity(&prog_id);
    Some(FallbackBrowser {
        id,
        name,
        command: command.display().to_string(),
    })
}

/// The executable registered for a URL ProgId, from HKCU before HKLM.
#[cfg(windows)]
fn prog_id_command(prog_id: &str) -> Option<PathBuf> {
    use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

    for root in [CURRENT_USER, LOCAL_MACHINE] {
        if let Ok(key) = root.open(format!(r"Software\Classes\{prog_id}\shell\open\command"))
            && let Ok(command) = key.get_string("")
            && let Some(exe) = executable_from_command(&command)
            && exe.is_file()
        {
            return Some(exe);
        }
    }
    None
}

#[cfg(windows)]
fn browser_picker_fallback_identity(prog_id: &str) -> (String, String) {
    let lowered = prog_id.to_ascii_lowercase();
    let name = if lowered.starts_with("microsoftedge") || lowered.starts_with("msedge") {
        "Microsoft Edge"
    } else if lowered.starts_with("chromehtml") {
        "Google Chrome"
    } else if lowered.starts_with("firefoxurl") {
        "Mozilla Firefox"
    } else if lowered.starts_with("bravehtml") {
        "Brave"
    } else if lowered.starts_with("operastable") || lowered.starts_with("opera") {
        "Opera Stable"
    } else if lowered.starts_with("vivaldi") {
        "Vivaldi"
    } else if lowered.starts_with("ie.http") || lowered.starts_with("iexplore") {
        "Internet Explorer"
    } else {
        prog_id
    };
    (name.to_string(), name.to_string())
}

/// Add DevBridge and its Azure DevOps link rule to the managed portable Browser Picker. The file is
/// created before the first launch when possible; an existing file is merged, never replaced with
/// a bare template, and a file that is not valid JSON is left untouched.
#[cfg(windows)]
fn configure_managed_browser_picker() -> Result<bool, String> {
    let Some(exe) = managed_browser_picker_path() else {
        return Ok(false);
    };
    let settings = exe.with_file_name("settings.json");
    let existing = match std::fs::read_to_string(&settings) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(format!("Could not read {}: {error}", settings.display()));
        }
    };
    let devbridge = std::env::current_exe()
        .map_err(|error| format!("Could not locate the DevBridge executable: {error}"))?;
    let fallback = previous_default_browser();
    let updated = configure_browser_picker_settings(
        existing.as_deref(),
        &devbridge.display().to_string(),
        fallback.as_ref(),
    )?;
    if existing.as_deref() != Some(updated.as_str()) {
        if let Some(parent) = settings.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("Could not prepare {}: {error}", parent.display()))?;
        }
        std::fs::write(&settings, updated)
            .map_err(|error| format!("Could not write {}: {error}", settings.display()))?;
    }
    Ok(true)
}

/// Merge DevBridge into a Browser Picker settings document. Existing browsers, rules and settings
/// are preserved; only DevBridge's browser entry, its one Regex rule, the previous default browser
/// as the fallback (when none is configured yet), `AlwaysUseDefaults` and `AlwaysPrompt` are set.
/// This is a pure helper so the merge is unit tested.
#[cfg(windows)]
fn configure_browser_picker_settings(
    existing: Option<&str>,
    devbridge: &str,
    fallback: Option<&FallbackBrowser>,
) -> Result<String, String> {
    let mut root = match existing {
        None => serde_json::Map::new(),
        Some(text) => match serde_json::from_str::<serde_json::Value>(text) {
            Ok(serde_json::Value::Object(map)) => map,
            Ok(_) => {
                return Err(
                    "Browser Picker's settings file is not a JSON object, so it was left unchanged."
                        .into(),
                );
            }
            Err(error) => {
                return Err(format!(
                    "Browser Picker's settings file could not be read: {error}. It was left unchanged."
                ));
            }
        },
    };
    root.entry("$schema")
        .or_insert_with(|| serde_json::json!(BROWSER_PICKER_SETTINGS_SCHEMA));
    root.insert("AlwaysUseDefaults".into(), serde_json::json!(true));
    root.insert("AlwaysPrompt".into(), serde_json::json!(false));

    let mut defaults = root
        .remove("Defaults")
        .and_then(|value| match value {
            serde_json::Value::Array(rows) => Some(rows),
            _ => None,
        })
        .unwrap_or_default();
    // Older DevBridge setup used hostname rules that routed every dev.azure.com page, and
    // earlier versions wrote a direct-link-only Regex rule. Replace both with the current link
    // rule below, but leave hostname rules owned by other browsers.
    defaults.retain(|rule| {
        let devbridge = browser_picker_rule_browser(rule)
            .is_some_and(|value| value.eq_ignore_ascii_case(BROWSER_PICKER_BROWSER_ID));
        let legacy_hostname = browser_picker_rule_is(rule, "Hostname")
            && rule
                .get("Pattern")
                .and_then(|value| value.as_str())
                .is_some_and(|value| {
                    value.eq_ignore_ascii_case("dev.azure.com")
                        || value.eq_ignore_ascii_case("visualstudio.com")
                });
        let legacy_regex = browser_picker_rule_is(rule, "Regex")
            && rule
                .get("Pattern")
                .and_then(|value| value.as_str())
                .is_some_and(|value| value == LEGACY_BROWSER_PICKER_RULE);
        !(devbridge && (legacy_hostname || legacy_regex))
    });
    let existing_fallback = defaults
        .iter()
        .find(|rule| browser_picker_rule_is(rule, "Default"))
        .and_then(browser_picker_rule_browser)
        .map(str::to_string);

    let mut browsers = root
        .remove("BrowserList")
        .and_then(|value| match value {
            serde_json::Value::Array(rows) => Some(rows),
            _ => None,
        })
        .unwrap_or_default();
    let mut browser = browsers
        .iter()
        .position(browser_picker_is_devbridge)
        .map(|index| browsers.remove(index))
        .unwrap_or_else(|| serde_json::json!({}));
    if let serde_json::Value::Object(fields) = &mut browser {
        fields.insert("Id".into(), serde_json::json!(BROWSER_PICKER_BROWSER_ID));
        fields
            .entry("Name")
            .or_insert_with(|| serde_json::json!("DevBridge"));
        fields.insert("Command".into(), serde_json::json!(devbridge));
        fields.insert("Executable".into(), serde_json::json!(devbridge));
        fields.insert("IconPath".into(), serde_json::json!(devbridge));
        fields.insert("ManualOverride".into(), serde_json::json!(true));
        fields.insert("Disabled".into(), serde_json::json!(false));
        fields.insert("Removed".into(), serde_json::json!(false));
        fields
            .entry("CommandArgs")
            .or_insert(serde_json::Value::Null);
        fields
            .entry("PrivacyArgs")
            .or_insert(serde_json::Value::Null);
        fields
            .entry("Usage")
            .or_insert_with(|| serde_json::json!(0));
        fields
            .entry("ManualOrder")
            .or_insert_with(|| serde_json::json!(0));
        fields
            .entry("ExpandFileUrls")
            .or_insert_with(|| serde_json::json!(false));
        fields
            .entry("ContainersEnabled")
            .or_insert_with(|| serde_json::json!(false));
        fields
            .entry("Profiles")
            .or_insert_with(|| serde_json::json!([]));
        fields
            .entry("ProfilesExpanded")
            .or_insert_with(|| serde_json::json!(false));
    }
    browsers.push(browser);

    let fallback_id = existing_fallback.or_else(|| fallback.map(|value| value.id.clone()));
    if let Some(id) = fallback_id.as_deref()
        && !browsers
            .iter()
            .any(|browser| browser_picker_browser_matches_id(browser, id))
        && let Some(fallback) = fallback.filter(|fallback| {
            fallback.id.eq_ignore_ascii_case(id) || fallback.name.eq_ignore_ascii_case(id)
        })
    {
        browsers.push(fallback_browser_json(fallback));
    }
    root.insert("BrowserList".into(), serde_json::Value::Array(browsers));

    if let Some(rule) = defaults.iter_mut().find(|rule| {
        browser_picker_rule_is(rule, "Regex")
            && rule
                .get("Pattern")
                .and_then(|value| value.as_str())
                .is_some_and(|value| value == BROWSER_PICKER_RULE)
    }) {
        if let serde_json::Value::Object(fields) = rule {
            fields.insert(
                "Browser".into(),
                serde_json::json!(BROWSER_PICKER_BROWSER_ID),
            );
            fields.insert("Action".into(), serde_json::json!("Open"));
        }
    } else {
        defaults.push(serde_json::json!({
            "Type": "Regex",
            "Pattern": BROWSER_PICKER_RULE,
            "Browser": BROWSER_PICKER_BROWSER_ID,
            "PrivateMode": false,
            "Action": "Open",
        }));
    }

    if let Some(fallback_id) = fallback_id {
        if let Some(rule) = defaults
            .iter_mut()
            .find(|rule| browser_picker_rule_is(rule, "Default"))
        {
            if browser_picker_rule_browser(rule).is_none()
                && let serde_json::Value::Object(fields) = rule
            {
                fields.insert("Browser".into(), serde_json::json!(fallback_id));
            }
        } else {
            defaults.push(serde_json::json!({
                "Type": "Default",
                "Pattern": "",
                "Browser": fallback_id,
                "PrivateMode": false,
                "Action": "Open",
            }));
        }
        root.insert("AlwaysAskWithoutDefault".into(), serde_json::json!(false));
    }
    root.insert("Defaults".into(), serde_json::Value::Array(defaults));

    serde_json::to_string_pretty(&serde_json::Value::Object(root))
        .map_err(|error| format!("Could not serialize Browser Picker settings: {error}"))
}

/// Whether a settings document already has the browser and rules DevBridge would add.
#[cfg(windows)]
fn browser_picker_settings_configured(text: &str) -> bool {
    let Ok(serde_json::Value::Object(root)) = serde_json::from_str::<serde_json::Value>(text)
    else {
        return false;
    };
    if root
        .get("AlwaysUseDefaults")
        .and_then(|value| value.as_bool())
        != Some(true)
    {
        return false;
    }
    if root.get("AlwaysPrompt").and_then(|value| value.as_bool()) == Some(true) {
        return false;
    }
    let Some(serde_json::Value::Array(browsers)) = root.get("BrowserList") else {
        return false;
    };
    if !browsers.iter().any(browser_picker_is_devbridge) {
        return false;
    }
    let Some(serde_json::Value::Array(defaults)) = root.get("Defaults") else {
        return false;
    };
    if defaults.iter().any(|rule| {
        browser_picker_rule_is(rule, "Hostname")
            && rule
                .get("Pattern")
                .and_then(|value| value.as_str())
                .is_some_and(|value| {
                    value.eq_ignore_ascii_case("dev.azure.com")
                        || value.eq_ignore_ascii_case("visualstudio.com")
                })
            && browser_picker_rule_browser(rule)
                .is_some_and(|value| value.eq_ignore_ascii_case(BROWSER_PICKER_BROWSER_ID))
    }) {
        return false;
    }
    defaults.iter().any(|rule| {
        rule.get("Type")
            .and_then(|value| value.as_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("Regex"))
            && rule
                .get("Pattern")
                .and_then(|value| value.as_str())
                .is_some_and(|value| value == BROWSER_PICKER_RULE)
            && rule
                .get("Browser")
                .and_then(|value| value.as_str())
                .is_some_and(|value| value.eq_ignore_ascii_case(BROWSER_PICKER_BROWSER_ID))
    })
}

/// The display name of the fallback browser from a settings document, when a Default rule exists.
#[cfg(windows)]
fn browser_picker_settings_fallback(text: &str) -> Option<String> {
    let Ok(serde_json::Value::Object(root)) = serde_json::from_str::<serde_json::Value>(text)
    else {
        return None;
    };
    let defaults = root.get("Defaults")?.as_array()?;
    let browser = defaults
        .iter()
        .find(|rule| {
            rule.get("Type")
                .and_then(|value| value.as_str())
                .is_some_and(|value| value.eq_ignore_ascii_case("Default"))
        })?
        .get("Browser")?
        .as_str()?
        .trim();
    if browser.is_empty() {
        return None;
    }
    let name = root
        .get("BrowserList")
        .and_then(|value| value.as_array())
        .and_then(|browsers| {
            browsers.iter().find_map(|entry| {
                let matches = ["Id", "Name"].iter().any(|key| {
                    entry
                        .get(*key)
                        .and_then(|value| value.as_str())
                        .is_some_and(|value| value.eq_ignore_ascii_case(browser))
                });
                matches
                    .then(|| entry.get("Name").and_then(|value| value.as_str()))
                    .flatten()
            })
        })
        .unwrap_or(browser);
    Some(name.to_string())
}

#[cfg(windows)]
fn browser_picker_is_devbridge(value: &serde_json::Value) -> bool {
    ["Id", "Name"].iter().any(|key| {
        value
            .get(*key)
            .and_then(|value| value.as_str())
            .is_some_and(|value| value.eq_ignore_ascii_case(BROWSER_PICKER_BROWSER_ID))
    })
}

#[cfg(windows)]
fn fallback_browser_json(fallback: &FallbackBrowser) -> serde_json::Value {
    serde_json::json!({
        "Id": fallback.id.clone(),
        "Name": fallback.name.clone(),
        "IconPath": fallback.command.clone(),
        "Command": fallback.command.clone(),
        "Executable": null,
        "CommandArgs": null,
        "PrivacyArgs": null,
        "Usage": 0,
        "Disabled": false,
        "Removed": false,
        "ManualOrder": 0,
        "ExpandFileUrls": false,
        "ManualOverride": false,
        "ContainersEnabled": false,
        "Profiles": [],
        "ProfilesExpanded": false
    })
}

#[cfg(windows)]
fn browser_picker_rule_is(rule: &serde_json::Value, kind: &str) -> bool {
    rule.get("Type")
        .and_then(|value| value.as_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(kind))
}

#[cfg(windows)]
fn browser_picker_rule_browser(rule: &serde_json::Value) -> Option<&str> {
    rule.get("Browser")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

#[cfg(windows)]
fn browser_picker_browser_matches_id(browser: &serde_json::Value, id: &str) -> bool {
    ["Id", "Name"].iter().any(|key| {
        browser
            .get(*key)
            .and_then(|value| value.as_str())
            .is_some_and(|value| value.eq_ignore_ascii_case(id))
    })
}

#[cfg(windows)]
fn paths_equal(first: &Path, second: &Path) -> bool {
    let normalize = |path: &Path| {
        path.display()
            .to_string()
            .replace('/', "\\")
            .to_ascii_lowercase()
    };
    normalize(first) == normalize(second)
}

#[cfg(windows)]
fn unique_stamp() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("{}-{nanos}", std::process::id())
}

#[cfg(windows)]
fn browser_picker_client() -> Result<Client, String> {
    Client::builder()
        .timeout(ROUTER_TIMEOUT)
        .connect_timeout(std::time::Duration::from_secs(30))
        .user_agent(concat!("DevBridge/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| format!("Could not prepare the Browser Picker download: {error}"))
}

#[cfg(windows)]
fn fetch_portable_release(client: &Client) -> Result<PortableRelease, String> {
    let response = client
        .get(BROWSER_PICKER_RELEASE_API)
        .header(ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .map_err(|error| {
            format!("Could not check Browser Picker releases: {error}. Open {BROWSER_PICKER_URL}.")
        })?;
    let status = response.status();
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        return Err(format!(
            "GitHub is rate limiting Browser Picker downloads. Try again later or open \
             {BROWSER_PICKER_URL}."
        ));
    }
    if !status.is_success() {
        return Err(format!(
            "GitHub returned HTTP {} while checking Browser Picker releases. Open \
             {BROWSER_PICKER_URL} to download it manually.",
            status.as_u16()
        ));
    }
    let body = response
        .text()
        .map_err(|error| format!("Could not read the Browser Picker release: {error}"))?;
    parse_portable_release(&body)
}

/// Select the `Portable.zip` asset and require the SHA-256 digest GitHub publishes for it.
#[cfg(windows)]
fn parse_portable_release(json: &str) -> Result<PortableRelease, String> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|error| format!("Could not read the Browser Picker release: {error}"))?;
    let tag = value
        .get("tag_name")
        .and_then(|value| value.as_str())
        .unwrap_or("latest");
    let assets = value
        .get("assets")
        .and_then(|value| value.as_array())
        .ok_or_else(|| "The Browser Picker release has no assets.".to_string())?;
    let asset = assets
        .iter()
        .find(|asset| asset.get("name").and_then(|value| value.as_str()) == Some(BROWSER_PICKER_ASSET))
        .ok_or_else(|| {
            format!(
                "The latest Browser Picker release ({tag}) does not include {BROWSER_PICKER_ASSET}. \
                 Open {BROWSER_PICKER_URL} to download it manually."
            )
        })?;
    let url = asset
        .get("browser_download_url")
        .and_then(|value| value.as_str())
        .filter(|url| url.starts_with("https://"))
        .ok_or_else(|| "The Browser Picker download URL is missing.".to_string())?;
    let digest = asset
        .get("digest")
        .and_then(|value| value.as_str())
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .filter(|digest| {
            digest.len() == 64
                && digest
                    .chars()
                    .all(|character| character.is_ascii_hexdigit())
        })
        .ok_or_else(|| {
            format!(
                "GitHub did not publish a SHA-256 digest for {BROWSER_PICKER_ASSET}, so DevBridge \
                 will not install it automatically. Download it manually from {BROWSER_PICKER_URL}."
            )
        })?;
    Ok(PortableRelease {
        tag: tag.to_string(),
        url: url.to_string(),
        sha256: digest.to_ascii_lowercase(),
    })
}

#[cfg(windows)]
fn download_portable(
    client: &Client,
    release: &PortableRelease,
    path: &Path,
) -> Result<(), String> {
    let response = client
        .get(&release.url)
        .header(ACCEPT, "application/octet-stream")
        .send()
        .map_err(|error| {
            format!(
                "Could not download Browser Picker: {error}. Open {BROWSER_PICKER_URL} to \
                 download it manually."
            )
        })?;
    if !response.status().is_success() {
        return Err(format!(
            "The Browser Picker download failed with HTTP {}. Open {BROWSER_PICKER_URL} to \
             download it manually.",
            response.status().as_u16()
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > BROWSER_PICKER_MAX_BYTES)
    {
        return Err("The Browser Picker download is larger than DevBridge accepts.".into());
    }
    let mut file = std::fs::File::create(path)
        .map_err(|error| format!("Could not save the Browser Picker download: {error}"))?;
    let mut limited = response.take(BROWSER_PICKER_MAX_BYTES + 1);
    let copied = std::io::copy(&mut limited, &mut file)
        .map_err(|error| format!("Could not save the Browser Picker download: {error}"))?;
    file.flush()
        .map_err(|error| format!("Could not save the Browser Picker download: {error}"))?;
    if copied > BROWSER_PICKER_MAX_BYTES {
        let _ = std::fs::remove_file(path);
        return Err("The Browser Picker download is larger than DevBridge accepts.".into());
    }
    verify_sha256_file(path, &release.sha256)
}

#[cfg(windows)]
fn verify_sha256_file(path: &Path, expected: &str) -> Result<(), String> {
    let mut file = std::fs::File::open(path)
        .map_err(|error| format!("Could not read the Browser Picker download: {error}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("Could not read the Browser Picker download: {error}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let actual = hex_lower(&hasher.finalize());
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        let _ = std::fs::remove_file(path);
        Err(format!(
            "The Browser Picker download did not match GitHub's SHA-256 digest, so DevBridge did \
             not install it. Download it manually from {BROWSER_PICKER_URL}."
        ))
    }
}

/// Lower-case hex for a digest, so `sha2`'s output type stays unformatted across versions.
#[cfg(windows)]
fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(windows)]
fn extract_portable(zip: &Path, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest)
        .map_err(|error| format!("Could not prepare the Browser Picker download: {error}"))?;
    let mut command = std::process::Command::new("powershell");
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Expand-Archive -LiteralPath $env:DEBRIDGE_BROWSER_PICKER_ZIP -DestinationPath $env:DEBRIDGE_BROWSER_PICKER_STAGE -Force",
        ])
        .env("DEBRIDGE_BROWSER_PICKER_ZIP", zip)
        .env("DEBRIDGE_BROWSER_PICKER_STAGE", dest);
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000);
    let output = run_capture_with_timeout(command, ROUTER_TIMEOUT, "PowerShell")?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr
        .lines()
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");
    Err(if detail.trim().is_empty() {
        "Could not extract the Browser Picker download.".into()
    } else {
        format!("Could not extract the Browser Picker download:\n{detail}")
    })
}

/// Open Windows' Default apps page, scoped to Browser Picker when the shell supports it, so the
/// user can make it the default browser (Windows does not allow apps to do this themselves).
/// Open Windows' Default apps page so the user can choose Browser Picker for http and https.
/// Windows does not allow apps to change this themselves, and the scoped `registeredAppUser`
/// URI is not honoured on every Windows 11 build, so the general page is the reliable target.
#[cfg(windows)]
pub fn open_default_apps_settings() -> Result<(), String> {
    std::process::Command::new("explorer.exe")
        .arg("ms-settings:defaultapps")
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Could not open Windows Default apps: {error}"))
}

#[cfg(not(windows))]
pub fn open_default_apps_settings() -> Result<(), String> {
    Err("Default apps settings are available on Windows only.".into())
}

/// The registry command that opens `devbridge://` links with `exe`.
#[cfg(windows)]
fn scheme_command(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", exe.display())
}

#[cfg(windows)]
fn register_scheme() -> Result<(), String> {
    use windows_registry::CURRENT_USER;

    let exe = std::env::current_exe()
        .map_err(|error| format!("Could not locate the DevBridge executable: {error}"))?;
    let classes = CURRENT_USER
        .create(SCHEME_KEY)
        .map_err(|error| format!("Could not register devbridge://: {error}"))?;
    classes
        .set_string("", format!("URL:{DEVBRIDGE_SCHEME}"))
        .map_err(|error| format!("Could not register devbridge://: {error}"))?;
    classes
        .set_string("URL Protocol", "")
        .map_err(|error| format!("Could not register devbridge:// (URL Protocol): {error}"))?;
    let set = |path: &str, value: String| {
        classes
            .create(path)
            .and_then(|key| key.set_string("", value))
            .map_err(|error| format!("Could not register devbridge:// ({path}): {error}"))
    };
    set("DefaultIcon", format!("\"{}\",0", exe.display()))?;
    set("shell\\open\\command", scheme_command(&exe))?;
    Ok(())
}

#[cfg(windows)]
fn scheme_registered() -> bool {
    use windows_registry::CURRENT_USER;

    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Ok(key) = CURRENT_USER.open(format!("{SCHEME_KEY}\\shell\\open\\command")) else {
        return false;
    };
    let Ok(command) = key.get_string("") else {
        return false;
    };
    command_matches(&scheme_command(&exe), &command)
}

/// Whether a registered shell command opens this executable, ignoring quoting, slashes and case.
#[cfg(windows)]
fn command_matches(expected: &str, actual: &str) -> bool {
    normalize_command(expected) == normalize_command(actual)
}

#[cfg(windows)]
fn normalize_command(value: &str) -> String {
    value
        .trim()
        .replace('"', "")
        .replace('/', "\\")
        .to_ascii_lowercase()
}

#[cfg(windows)]
fn find_browser_picker() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DEBRIDGE_BROWSER_PICKER")
        && !path.is_empty()
    {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(path) = browser_picker_from_registry() {
        return Some(path);
    }
    if let Some(path) = managed_browser_picker_path() {
        return Some(path);
    }
    find_on_path("BrowserPicker.exe").or_else(|| {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
        let program_files_x86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
        let mut candidates = Vec::new();
        for root in program_files.into_iter().chain(program_files_x86) {
            candidates.push(root.join("BrowserPicker/BrowserPicker.exe"));
        }
        if let Some(local) = local {
            candidates.push(local.join("Programs/BrowserPicker/BrowserPicker.exe"));
            candidates.push(local.join("Microsoft/WinGet/Links/BrowserPicker.exe"));
        }
        candidates.into_iter().find(|path| path.is_file())
    })
}

/// Browser Picker records its executable in the per-user portable registration or the
/// machine-wide capabilities key. Reading it finds portable builds wherever they were unpacked.
#[cfg(windows)]
fn browser_picker_from_registry() -> Option<PathBuf> {
    use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

    let candidates = [
        (
            CURRENT_USER,
            r"Software\Classes\BrowserPickerPortable\shell\open\command",
        ),
        (
            CURRENT_USER,
            r"Software\BrowserPickerPortable\Capabilities\shell\open\command",
        ),
        (
            LOCAL_MACHINE,
            r"SOFTWARE\BrowserPicker\Capabilities\shell\open\command",
        ),
        (
            LOCAL_MACHINE,
            r"SOFTWARE\Classes\BrowserPicker\shell\open\command",
        ),
    ];
    for (root, path) in candidates {
        if let Ok(key) = root.open(path)
            && let Ok(command) = key.get_string("")
            && let Some(exe) = executable_from_command(&command)
            && exe.is_file()
        {
            return Some(exe);
        }
    }
    None
}

/// The executable in a quoted `"C:\Program Files\…\BrowserPicker.exe" "%1"` command.
#[cfg(windows)]
fn executable_from_command(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"')
        && let Some(end) = rest.find('"')
        && end > 0
    {
        return Some(PathBuf::from(&rest[..end]));
    }
    let end = command
        .to_ascii_lowercase()
        .find(".exe")
        .map(|index| index + 4)?;
    Some(PathBuf::from(command[..end].trim()))
}

/// The default `https` handler. Windows 11 can keep the current choice in `UserChoiceLatest`
/// without updating `UserChoice`, so both are read (newest first).
#[cfg(windows)]
fn default_browser_prog_id() -> Option<String> {
    use windows_registry::CURRENT_USER;

    let base = r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https";
    // Windows 11 writes the ProgId subkey's default value; older builds use `UserChoice`.
    if let Ok(key) = CURRENT_USER.open(format!(r"{base}\UserChoiceLatest\ProgId"))
        && let Ok(value) = key.get_string("")
        && !value.trim().is_empty()
    {
        return Some(value);
    }
    for path in [
        format!(r"{base}\UserChoiceLatest"),
        format!(r"{base}\UserChoice"),
    ] {
        if let Ok(key) = CURRENT_USER.open(path)
            && let Ok(value) = key.get_string("ProgId")
            && !value.trim().is_empty()
        {
            return Some(value);
        }
    }
    None
}

#[cfg(windows)]
fn is_browser_picker_prog_id(prog_id: &str) -> bool {
    let lowered = prog_id.to_ascii_lowercase();
    lowered == "browserpicker" || lowered == "browserpickerportable"
}

/// Friendly name for the ProgId Windows stores for the default `https` handler.
#[cfg(windows)]
fn browser_name_for_prog_id(prog_id: &str) -> Option<&'static str> {
    let lowered = prog_id.to_ascii_lowercase();
    if lowered.starts_with("microsoftedge") || lowered.starts_with("msedge") {
        Some("Microsoft Edge")
    } else if lowered.starts_with("chromehtml") {
        Some("Google Chrome")
    } else if lowered.starts_with("firefoxurl") {
        Some("Firefox")
    } else if lowered.starts_with("bravehtml") {
        Some("Brave")
    } else if lowered.starts_with("operastable") || lowered.starts_with("opera") {
        Some("Opera")
    } else if lowered.starts_with("vivaldi") {
        Some("Vivaldi")
    } else if is_browser_picker_prog_id(&lowered) {
        Some("Browser Picker")
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn probe_macos() -> DeepLinkStatus {
    let config_path = finicky_config_path();
    let default_browser = default_browser_bundle();
    DeepLinkStatus {
        supported: true,
        brew: find_brew(),
        finicky_app: find_finicky_app(),
        config_state: config_path
            .as_deref()
            .map(config_state)
            .unwrap_or(ConfigState::Missing),
        config_path,
        default_browser_name: default_browser
            .as_deref()
            .map(browser_name)
            .unwrap_or_else(|| "Unknown".into()),
        finicky_default: default_browser.as_deref() == Some(FINICKY_BUNDLE_ID),
        default_browser,
        devbridge_bundle_id: current_bundle_id(),
        app_bundle: current_app_bundle(),
        scheme_registered: false,
        browser_picker: None,
        browser_picker_managed: false,
        browser_picker_configured: false,
        browser_picker_fallback: None,
        browser_picker_default: false,
    }
}

#[cfg(target_os = "macos")]
fn setup_macos(fallback_browser: Option<&str>) -> Result<SetupOutcome, String> {
    let mut status = probe_macos();

    if status.finicky_app.is_none() {
        install_finicky(status.brew.as_deref())?;
        status = probe_macos();
        if status.finicky_app.is_none() {
            return Err(
                "Finicky was installed but DevBridge could not find Finicky.app. Install it from \
                 https://finicky.dev and retry."
                    .into(),
            );
        }
    }

    let devbridge_bundle = status.devbridge_bundle_id.clone().ok_or_else(|| {
        "DevBridge is not running from its app bundle, so the devbridge:// scheme cannot be \
         registered. Install and launch DevBridge.app, then retry."
            .to_string()
    })?;
    let config_path = status
        .config_path
        .clone()
        .or_else(finicky_config_path)
        .ok_or_else(|| "Could not locate the home folder for ~/.finicky.js.".to_string())?;

    let stored_fallback = fallback_browser
        .map(str::trim)
        .filter(|value| !value.is_empty() && *value != FINICKY_BUNDLE_ID);
    let fallback = status
        .default_browser
        .as_deref()
        .filter(|bundle| *bundle != FINICKY_BUNDLE_ID)
        .map(str::to_string)
        .or_else(|| stored_fallback.map(str::to_string))
        .unwrap_or_else(|| FALLBACK_BROWSER.to_string());

    let state = config_state(&config_path);
    if state == ConfigState::UserOther {
        return Ok(SetupOutcome::ManualConfig {
            status,
            snippet: manual_config_snippet(&fallback, &devbridge_bundle),
            path: config_path,
        });
    }
    if state == ConfigState::Missing || state == ConfigState::Managed {
        write_atomic(&config_path, &config_script(&fallback, &devbridge_bundle))?;
    }

    if let Some(app) = status.app_bundle.as_deref() {
        register_scheme(app)?;
    }
    if let Some(app) = status.finicky_app.as_deref() {
        launch_app(app);
    }

    status = probe_macos();
    Ok(SetupOutcome::Ready {
        status,
        fallback_browser: Some(fallback),
    })
}

#[cfg(target_os = "macos")]
fn disable_macos(fallback_browser: Option<&str>) -> Result<(), String> {
    let Some(path) = finicky_config_path() else {
        return Ok(());
    };
    if config_state(&path) != ConfigState::Managed {
        return Ok(());
    }

    let status = probe_macos();
    if status.finicky_default {
        let fallback = fallback_browser
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != FINICKY_BUNDLE_ID)
            .unwrap_or(FALLBACK_BROWSER);
        write_atomic(&path, &passthrough_script(fallback))?;
    } else {
        std::fs::remove_file(&path)
            .map_err(|err| format!("Could not remove {}: {err}", path.display()))?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn install_finicky(brew: Option<&Path>) -> Result<(), String> {
    let Some(brew) = brew else {
        return Err(
            "Homebrew is required to install Finicky. Install it from https://brew.sh and retry."
                .into(),
        );
    };
    let mut command = std::process::Command::new(brew);
    command
        .args(["install", "--cask", "finicky"])
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("HOMEBREW_NO_ANALYTICS", "1")
        .env("HOMEBREW_NO_COLOR", "1")
        .env("NONINTERACTIVE", "1")
        .env("NO_COLOR", "1");
    let output = run_capture_with_timeout(command, BREW_TIMEOUT, "Homebrew")?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr
        .lines()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");
    Err(if detail.trim().is_empty() {
        "Homebrew could not install Finicky.".into()
    } else {
        format!("Homebrew could not install Finicky:\n{detail}")
    })
}

#[cfg(any(target_os = "macos", windows))]
fn run_capture_with_timeout(
    mut command: std::process::Command,
    timeout: std::time::Duration,
    label: &str,
) -> Result<std::process::Output, String> {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::Instant;

    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Could not start {label}: {err}"))?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(out) = stdout.as_mut() {
            let _ = out.read_to_end(&mut bytes);
        }
        bytes
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(err) = stderr.as_mut() {
            let _ = err.read_to_end(&mut bytes);
        }
        bytes
    });

    let started = Instant::now();
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|err| format!("Could not wait for {label}: {err}"))?
        {
            break status;
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{label} timed out."));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };

    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

#[cfg(target_os = "macos")]
fn find_brew() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DEBRIDGE_BREW")
        && !path.is_empty()
    {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    find_on_path("brew").or_else(|| {
        ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"]
            .into_iter()
            .map(PathBuf::from)
            .find(|path| path.is_file())
    })
}

#[cfg(target_os = "macos")]
fn find_finicky_app() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DEBRIDGE_FINICKY") {
        let path = PathBuf::from(path);
        if path.is_dir() {
            return Some(path);
        }
    }
    let mut candidates = Vec::new();
    if let Some(home) = home_dir() {
        candidates.push(home.join("Applications/Finicky.app"));
    }
    candidates.push(PathBuf::from("/Applications/Finicky.app"));
    candidates.into_iter().find(|path| path.is_dir())
}

#[cfg(target_os = "macos")]
fn finicky_config_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DEBRIDGE_FINICKY_CONFIG") {
        return Some(PathBuf::from(path));
    }
    Some(active_config_path(&home_dir()?))
}

/// Finicky's config lookup order. Writing `~/.finicky.js` when a lower-priority user config
/// exists would shadow that config, so the active path is the first one that exists, or the
/// default path when none do.
fn active_config_path(home: &Path) -> PathBuf {
    let candidates = [
        home.join(CONFIG_FILE),
        home.join(".config/finicky.js"),
        home.join(".config/finicky/finicky.js"),
    ];
    candidates
        .iter()
        .find(|path| path.is_file())
        .cloned()
        .unwrap_or_else(|| candidates[0].clone())
}

#[cfg(target_os = "macos")]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(target_os = "macos")]
fn current_app_bundle() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DEBRIDGE_APP_BUNDLE") {
        let path = PathBuf::from(path);
        if path.is_dir() {
            return Some(path);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let macos = exe.parent()?;
    if macos.file_name()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    contents.parent().map(Path::to_path_buf)
}

#[cfg(target_os = "macos")]
fn current_bundle_id() -> Option<String> {
    let app = current_app_bundle()?;
    let plist = app.join("Contents/Info.plist");
    let output = std::process::Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
        .arg(plist)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

#[cfg(target_os = "macos")]
fn register_scheme(app_bundle: &Path) -> Result<(), String> {
    let lsregister = Path::new(
        "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister",
    );
    if !lsregister.is_file() {
        return Ok(());
    }
    let status = std::process::Command::new(lsregister)
        .arg("-f")
        .arg(app_bundle)
        .status()
        .map_err(|err| format!("Could not register the devbridge:// scheme: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Launch Services could not register the devbridge:// scheme.".into())
    }
}

#[cfg(target_os = "macos")]
fn launch_app(app: &Path) {
    let _ = std::process::Command::new("/usr/bin/open").arg(app).spawn();
}

#[cfg(target_os = "macos")]
fn default_browser_bundle() -> Option<String> {
    let home = home_dir()?;
    let plist = home
        .join("Library/Preferences/com.apple.LaunchServices/com.apple.launchservices.secure.plist");
    let output = std::process::Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-"])
        .arg(plist)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_default_browser_json(&String::from_utf8(output.stdout).ok()?)
}

fn parse_default_browser_json(json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let handlers = value.get("LSHandlers")?.as_array()?;
    handlers
        .iter()
        .find(|handler| {
            handler
                .get("LSHandlerURLScheme")
                .and_then(|value| value.as_str())
                == Some("https")
        })
        .and_then(|handler| {
            handler
                .get("LSHandlerRoleAll")
                .and_then(|value| value.as_str())
                .or_else(|| {
                    handler
                        .get("LSHandlerRoleViewer")
                        .and_then(|value| value.as_str())
                })
        })
        .map(str::to_string)
}

pub fn browser_name(bundle: &str) -> String {
    match bundle {
        "com.apple.Safari" => "Safari".into(),
        "com.microsoft.edgemac" | "com.microsoft.edgemac.beta" => "Microsoft Edge".into(),
        "com.google.Chrome" | "com.google.Chrome.beta" => "Google Chrome".into(),
        "org.mozilla.firefox" => "Firefox".into(),
        "company.thebrowser.Browser" => "Arc".into(),
        "se.johnste.finicky" => "Finicky".into(),
        other => other.to_string(),
    }
}

fn js_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(target_os = "macos")]
fn write_atomic(path: &Path, contents: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent folder.", path.display()))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(CONFIG_FILE);
    let temporary = parent.join(format!(".{name}.devbridge-{}", std::process::id()));
    std::fs::write(&temporary, contents)
        .map_err(|err| format!("Could not write {}: {err}", temporary.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o644));
    }
    std::fs::rename(&temporary, path).map_err(|err| {
        let _ = std::fs::remove_file(&temporary);
        format!("Could not replace {}: {err}", path.display())
    })
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_config_rewrites_all_three_link_shapes() {
        let script = config_script("com.microsoft.edgemac", "com.trojanmartin.devbridge.beta");
        assert!(script.starts_with(MANAGED_MARKER));
        assert!(script.contains("com.microsoft.edgemac"));
        assert!(script.contains("com.trojanmartin.devbridge.beta"));
        assert!(script.contains("asUrl"));
        assert!(script.contains("adoLink"));
        assert!(script.contains("isSafelinksWrapper"));
        assert!(script.contains("teams.public.onecdn.static.microsoft"));
        assert!(script.contains("forceBrowser"));
        assert!(script.contains("searchParams.get(\"devbridge\")"));
        assert!(script.contains("isPullRequest"));
        assert!(script.contains("isPipelineRun"));
        assert!(script.contains("isRepository"));
        assert!(script.contains("devbridge://open?url="));
        assert!(
            !script.contains("({ url })"),
            "Finicky 4.2 passes a URL instance, not a legacy object"
        );
    }

    #[test]
    fn manual_snippet_is_not_marked_as_managed() {
        let snippet =
            manual_config_snippet("com.microsoft.edgemac", "com.trojanmartin.devbridge.beta");
        assert!(!snippet.starts_with(MANAGED_MARKER));
        assert!(snippet.contains("devbridge://open?url="));
        assert!(snippet.contains("com.trojanmartin.devbridge.beta"));
    }

    #[test]
    fn config_state_recognizes_managed_and_user_files() {
        let dir = std::env::temp_dir().join(format!(
            "devbridge-deep-links-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(CONFIG_FILE);

        assert_eq!(config_state(&path), ConfigState::Missing);

        std::fs::write(
            &path,
            config_script("com.apple.Safari", "com.trojanmartin.devbridge"),
        )
        .expect("managed config");
        assert_eq!(config_state(&path), ConfigState::Managed);

        std::fs::write(
            &path,
            "export default { handlers: [{ match: 'x', browser: 'devbridge://open?url=x' }] };",
        )
        .expect("user config");
        assert_eq!(config_state(&path), ConfigState::UserConfigured);

        std::fs::write(&path, "export default { defaultBrowser: 'Safari' };")
            .expect("plain user config");
        assert_eq!(config_state(&path), ConfigState::UserOther);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn active_config_path_does_not_shadow_a_lower_priority_user_config() {
        let dir = std::env::temp_dir().join(format!(
            "devbridge-finicky-paths-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let nested = dir.join(".config/finicky");
        std::fs::create_dir_all(&nested).expect("temp dirs");
        assert_eq!(active_config_path(&dir), dir.join(CONFIG_FILE));

        let nested_config = nested.join("finicky.js");
        std::fs::write(&nested_config, "export default {}").expect("nested config");
        assert_eq!(active_config_path(&dir), nested_config);

        let dot_config = dir.join(".config/finicky.js");
        std::fs::write(&dot_config, "export default {}").expect("dot config");
        assert_eq!(active_config_path(&dir), dot_config);

        let home_config = dir.join(CONFIG_FILE);
        std::fs::write(&home_config, "export default {}").expect("home config");
        assert_eq!(active_config_path(&dir), home_config);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn passthrough_config_has_no_rewrite_or_handler() {
        let script = passthrough_script("com.microsoft.edgemac");
        assert!(script.starts_with(MANAGED_MARKER));
        assert!(script.contains("com.microsoft.edgemac"));
        assert!(!script.contains("devbridge://"));
    }

    #[test]
    fn default_browser_is_read_from_launch_services() {
        let json = r#"{
            "LSHandlers": [
                {"LSHandlerURLScheme": "mailto", "LSHandlerRoleAll": "com.apple.mail"},
                {"LSHandlerURLScheme": "https", "LSHandlerRoleAll": "com.microsoft.edgemac"},
                {"LSHandlerURLScheme": "http", "LSHandlerRoleAll": "com.microsoft.edgemac"}
            ]
        }"#;
        assert_eq!(
            parse_default_browser_json(json).as_deref(),
            Some("com.microsoft.edgemac")
        );
        assert_eq!(browser_name("com.microsoft.edgemac"), "Microsoft Edge");
        assert_eq!(browser_name("com.apple.Safari"), "Safari");
    }

    #[test]
    fn javascript_strings_escape_quotes_and_backslashes() {
        assert_eq!(js_string(r#"a"b\c"#), r#""a\"b\\c""#);
    }

    #[test]
    fn supported_platforms_and_router_names_are_reported() {
        assert_eq!(supported(), cfg!(any(target_os = "macos", windows)));
        if cfg!(target_os = "macos") {
            assert_eq!(router_name(), "Finicky");
            assert!(router_url().contains("finicky"));
        } else if cfg!(windows) {
            assert_eq!(router_name(), "Browser Picker");
            assert!(router_url().contains("BrowserPicker"));
        }
    }

    #[test]
    fn browser_picker_command_is_a_plain_program_path() {
        let command = browser_picker_command().expect("current exe");
        assert!(!command.contains("%url%"));
        assert!(!command.contains('"'));
        assert_eq!(
            command,
            std::env::current_exe().unwrap().display().to_string()
        );
    }

    #[cfg(windows)]
    #[test]
    fn registered_commands_match_quoting_slashes_and_case() {
        let expected = r#""C:\Tools\DevBridge\devbridge.exe" "%1""#;
        assert!(command_matches(
            expected,
            r#""C:\Tools\DevBridge\devbridge.exe" "%1""#
        ));
        assert!(command_matches(
            expected,
            r#"C:\Tools\DevBridge\devbridge.exe "%1""#
        ));
        assert!(command_matches(
            expected,
            r#""c:/tools/devbridge/DEVBRIDGE.EXE" "%1""#
        ));
        assert!(!command_matches(
            expected,
            r#""C:\Tools\Other\devbridge.exe" "%1""#
        ));
    }

    #[cfg(windows)]
    #[test]
    fn browser_picker_fallback_identity_matches_well_known_names() {
        assert_eq!(
            browser_picker_fallback_identity("MSEdgeHTM"),
            ("Microsoft Edge".into(), "Microsoft Edge".into())
        );
        assert_eq!(
            browser_picker_fallback_identity("ChromeHTML"),
            ("Google Chrome".into(), "Google Chrome".into())
        );
        assert_eq!(
            browser_picker_fallback_identity("FirefoxURL-308046B0AF4A39CB"),
            ("Mozilla Firefox".into(), "Mozilla Firefox".into())
        );
        assert_eq!(
            browser_picker_fallback_identity("OperaStable"),
            ("Opera Stable".into(), "Opera Stable".into())
        );
        assert_eq!(
            browser_picker_fallback_identity("SomethingHTML"),
            ("SomethingHTML".into(), "SomethingHTML".into())
        );
    }

    #[cfg(windows)]
    #[test]
    fn browser_picker_commands_yield_the_registered_executable() {
        assert_eq!(
            executable_from_command(r#""C:\Program Files\BrowserPicker\BrowserPicker.exe" "%1""#),
            Some(PathBuf::from(
                r"C:\Program Files\BrowserPicker\BrowserPicker.exe"
            ))
        );
        assert_eq!(
            executable_from_command(r#"C:\Tools\BrowserPicker.exe "%1""#),
            Some(PathBuf::from(r"C:\Tools\BrowserPicker.exe"))
        );
        assert_eq!(executable_from_command("not a command"), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_prog_ids_map_to_friendly_browser_names() {
        assert_eq!(
            browser_name_for_prog_id("MSEdgeHTM"),
            Some("Microsoft Edge")
        );
        assert_eq!(
            browser_name_for_prog_id("ChromeHTML"),
            Some("Google Chrome")
        );
        assert_eq!(
            browser_name_for_prog_id("FirefoxURL-308046B0AF4A39CB"),
            Some("Firefox")
        );
        assert_eq!(
            browser_name_for_prog_id("BrowserPicker"),
            Some("Browser Picker")
        );
        assert_eq!(
            browser_name_for_prog_id("BrowserPickerPortable"),
            Some("Browser Picker")
        );
        assert_eq!(browser_name_for_prog_id("SomethingElse"), None);
    }

    #[cfg(windows)]
    #[test]
    fn browser_picker_portable_release_requires_an_asset_and_sha256_digest() {
        let json = r#"{
            "tag_name": "v3.2.6",
            "assets": [
                {"name": "BrowserPicker.msi", "browser_download_url": "https://example.test/BrowserPicker.msi", "digest": "sha256:aaaa"},
                {"name": "Portable.zip", "browser_download_url": "https://example.test/Portable.zip", "digest": "sha256:1D622E82ABA902EC95757C782C2EAB2DD5E0536E81B092ACED28C55BAFAB6C64"}
            ]
        }"#;
        let release = parse_portable_release(json).expect("portable release");
        assert_eq!(release.tag, "v3.2.6");
        assert_eq!(release.url, "https://example.test/Portable.zip");
        assert_eq!(
            release.sha256,
            "1d622e82aba902ec95757c782c2eab2dd5e0536e81b092aced28c55bafab6c64"
        );

        let no_digest = json.replace(
            r#", "digest": "sha256:1D622E82ABA902EC95757C782C2EAB2DD5E0536E81B092ACED28C55BAFAB6C64""#,
            "",
        );
        assert!(
            parse_portable_release(&no_digest)
                .expect_err("missing digest")
                .contains("SHA-256")
        );

        let no_asset = json.replace("Portable.zip", "Dependent.zip");
        assert!(
            parse_portable_release(&no_asset)
                .expect_err("missing asset")
                .contains("Portable.zip")
        );
    }

    #[cfg(windows)]
    #[test]
    fn browser_picker_downloads_must_match_the_published_digest() {
        let dir = std::env::temp_dir().join(format!(
            "devbridge-browser-picker-digest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("Portable.zip");
        std::fs::write(&path, b"hello").expect("download fixture");
        assert!(
            verify_sha256_file(
                &path,
                "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
            )
            .is_ok()
        );
        std::fs::write(&path, b"tampered").expect("download fixture");
        assert!(
            verify_sha256_file(
                &path,
                "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
            )
            .is_err()
        );
        assert!(!path.exists(), "a failed digest must remove the download");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn browser_picker_rule_matches_only_supported_ado_links() {
        // Browser Picker uses .NET regex, whose lookahead excludes ?devbridge=web. The Rust regex
        // crate has no lookahead, so validate the URL shapes without that one assertion.
        let shapes = BROWSER_PICKER_RULE.replace("(?!.*[?&]devbridge=web(?:[&#]|$))", "");
        let rule = regex::Regex::new(&shapes).expect("valid Browser Picker regex");
        assert!(BROWSER_PICKER_RULE.contains("devbridge=web"));
        assert!(BROWSER_PICKER_RULE.contains("teams\\.public\\.onecdn\\.static\\.microsoft"));
        assert!(BROWSER_PICKER_RULE.contains("safelinks\\.protection\\.outlook\\.com"));
        for url in [
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915/?_a=files#top",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915?view=files#discussion",
            "https://dev.azure.com/_git/Catalog/pullrequest/1",
            "https://dev.azure.com/contoso/Platform/_git/Catalog",
            "https://dev.azure.com/contoso/Platform/_git/Catalog?version=GBmain",
            "https://dev.azure.com/_git/Catalog",
            "https://dev.azure.com/contoso/Platform/_build/results?buildId=123",
            "https://dev.azure.com/contoso/Platform/_build/results?definitionId=1&buildId=123&view=logs",
            "https://dev.azure.com/contoso/Platform/_build?buildId=123",
            "https://dev.azure.com/_build/results?buildId=1",
            "https://contoso.visualstudio.com/Platform/_git/Catalog/pullrequest/42",
            "https://contoso.visualstudio.com/DefaultCollection/Platform/_git/Catalog/pullrequest/42",
            "https://teams.public.onecdn.static.microsoft/evergreen-assets/safelinks/2/atp-safelinks.html?locale=en-us&url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_git%2FErp%2Fpullrequest%2F31938&dest=https%3A%2F%2Fteams.microsoft.com%2Fapi%2Fmt",
            "https://statics.teams.cdn.office.net/evergreen-assets/safelinks/1/atp-safelinks.html?url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_git%2FCatalog",
            "https://eur03.safelinks.protection.outlook.com/?url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_git%2FCatalog%2Fpullrequest%2F7&data=05%7C02%7C",
            "https://contoso.safelinks.protection.outlook.com/?url=https%3A%2F%2Fcontoso.visualstudio.com%2FPlatform%2F_git%2FCatalog%2Fpullrequest%2F42&data=x",
        ] {
            assert!(rule.is_match(url), "should match {url}");
        }
        for url in [
            "https://dev.azure.com/contoso/Platform/_wiki/Home",
            "https://dev.azure.com/contoso/Platform/_build",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/commit/abc",
            "https://marketplace.visualstudio.com/items?itemName=x",
            "https://visualstudio.com/Platform/_git/Catalog",
            "https://example.com/_git/repo",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915/extra",
            "https://teams.public.onecdn.static.microsoft/evergreen-assets/safelinks/2/atp-safelinks.html?url=https%3A%2F%2Fexample.com%2Fnot-ado",
            "https://teams.public.onecdn.static.microsoft/evergreen-assets/safelinks/2/atp-safelinks.html?locale=en-us",
            "https://eur03.safelinks.protection.outlook.com/?url=https%3A%2F%2Fexample.com%2Fnot-ado&data=05",
            "https://teams.microsoft.com/l/meetup-join/19%3ameeting",
        ] {
            assert!(!rule.is_match(url), "should not match {url}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn browser_picker_settings_are_merged_without_losing_user_configuration() {
        let existing = r#"{
            "FirstTime": false,
            "AlwaysPrompt": true,
            "AlwaysUseDefaults": false,
            "BrowserList": [
                {"Id": "Chrome", "Name": "Chrome", "Command": "C:\\Chrome.exe", "Disabled": false, "Removed": false, "Usage": 7, "Profiles": []}
            ],
            "Defaults": [
                {"Type": "Hostname", "Pattern": "dev.azure.com", "Browser": "DevBridge", "PrivateMode": false, "Action": "Open"},
                {"Type": "Hostname", "Pattern": "github.com", "Browser": "Chrome", "PrivateMode": false, "Action": "Open"},
                {"Type": "Default", "Pattern": "", "Browser": "Chrome", "PrivateMode": false, "Action": "Open"}
            ],
            "SortBy": 2
        }"#;
        let edge = FallbackBrowser {
            id: "Microsoft Edge".into(),
            name: "Microsoft Edge".into(),
            command: r"C:\Edge\msedge.exe".into(),
        };
        let output = configure_browser_picker_settings(
            Some(existing),
            r"C:\Tools\DevBridge\devbridge.exe",
            Some(&edge),
        )
        .expect("configured settings");
        let value: serde_json::Value = serde_json::from_str(&output).expect("json");
        assert_eq!(value["AlwaysUseDefaults"], true);
        assert_eq!(value["AlwaysPrompt"], false);
        assert_eq!(value["AlwaysAskWithoutDefault"], false);
        assert_eq!(value["SortBy"], 2, "unrelated settings are preserved");

        let browsers = value["BrowserList"].as_array().expect("browsers");
        assert!(
            browsers
                .iter()
                .any(|browser| browser["Id"] == "Chrome" && browser["Usage"] == 7),
            "existing browsers are preserved"
        );
        let devbridge = browsers
            .iter()
            .find(|browser| browser["Id"] == "DevBridge")
            .expect("DevBridge browser");
        assert_eq!(devbridge["Command"], r"C:\Tools\DevBridge\devbridge.exe");
        assert_eq!(devbridge["Executable"], r"C:\Tools\DevBridge\devbridge.exe");
        assert_eq!(devbridge["ManualOverride"], true);
        assert!(
            !browsers
                .iter()
                .any(|browser| browser["Id"] == "Microsoft Edge"),
            "the existing fallback is not replaced"
        );

        let defaults = value["Defaults"].as_array().expect("defaults");
        assert!(
            defaults
                .iter()
                .any(|rule| rule["Pattern"] == "github.com" && rule["Browser"] == "Chrome")
        );
        assert!(
            !defaults.iter().any(|rule| {
                rule["Type"] == "Hostname"
                    && (rule["Pattern"] == "dev.azure.com" || rule["Pattern"] == "visualstudio.com")
                    && rule["Browser"] == "DevBridge"
            }),
            "the old broad hostname rules are removed"
        );
        assert!(
            defaults.iter().any(|rule| {
                rule["Type"] == "Regex"
                    && rule["Pattern"] == BROWSER_PICKER_RULE
                    && rule["Browser"] == "DevBridge"
            }),
            "the precise Azure DevOps rule is present"
        );
        assert!(
            defaults
                .iter()
                .any(|rule| rule["Type"] == "Default" && rule["Browser"] == "Chrome"),
            "an existing fallback is preserved"
        );
        assert!(browser_picker_settings_configured(&output));
        assert_eq!(
            browser_picker_settings_fallback(&output).as_deref(),
            Some("Chrome")
        );

        let again = configure_browser_picker_settings(
            Some(&output),
            r"C:\Tools\DevBridge\devbridge.exe",
            Some(&edge),
        )
        .expect("idempotent settings");
        let value: serde_json::Value = serde_json::from_str(&again).expect("json");
        assert_eq!(
            value["BrowserList"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|browser| browser["Id"] == "DevBridge")
                .count(),
            1
        );
        assert_eq!(
            value["Defaults"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|rule| rule["Pattern"] == BROWSER_PICKER_RULE)
                .count(),
            1
        );
        assert_eq!(
            value["Defaults"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|rule| rule["Type"] == "Default")
                .count(),
            1
        );

        assert!(
            configure_browser_picker_settings(
                Some("not json"),
                r"C:\DevBridge\devbridge.exe",
                None
            )
            .expect_err("invalid settings")
            .contains("left unchanged")
        );
    }

    #[cfg(windows)]
    #[test]
    fn browser_picker_startup_refresh_replaces_the_legacy_direct_rule() {
        let existing = serde_json::json!({
            "BrowserList": [
                {"Id": "Chrome", "Name": "Chrome", "Command": "C:\\Chrome.exe", "Profiles": []}
            ],
            "Defaults": [
                {"Type": "Regex", "Pattern": LEGACY_BROWSER_PICKER_RULE, "Browser": "DevBridge", "PrivateMode": false, "Action": "Open"},
                {"Type": "Default", "Pattern": "", "Browser": "Chrome", "PrivateMode": false, "Action": "Open"}
            ]
        })
        .to_string();
        let output = configure_browser_picker_settings(
            Some(&existing),
            r"C:\Tools\DevBridge\devbridge.exe",
            None,
        )
        .expect("refreshed settings");
        let value: serde_json::Value = serde_json::from_str(&output).expect("json");
        let defaults = value["Defaults"].as_array().expect("defaults");
        assert!(
            !defaults
                .iter()
                .any(|rule| rule["Pattern"] == LEGACY_BROWSER_PICKER_RULE),
            "the old direct-only rule is removed"
        );
        assert_eq!(
            defaults
                .iter()
                .filter(|rule| rule["Pattern"] == BROWSER_PICKER_RULE)
                .count(),
            1,
            "the current SafeLinks-aware rule replaces it exactly once"
        );
        assert!(browser_picker_settings_configured(&output));
        assert_eq!(
            browser_picker_settings_fallback(&output).as_deref(),
            Some("Chrome")
        );
    }

    #[cfg(windows)]
    #[test]
    fn browser_picker_settings_add_the_previous_default_as_fallback() {
        let edge = FallbackBrowser {
            id: "Microsoft Edge".into(),
            name: "Microsoft Edge".into(),
            command: r"C:\Edge\msedge.exe".into(),
        };
        let output = configure_browser_picker_settings(
            None,
            r"C:\Tools\DevBridge\devbridge.exe",
            Some(&edge),
        )
        .expect("fresh settings");
        let value: serde_json::Value = serde_json::from_str(&output).expect("json");
        let browsers = value["BrowserList"].as_array().expect("browsers");
        let fallback = browsers
            .iter()
            .find(|browser| browser["Id"] == "Microsoft Edge")
            .expect("fallback browser entry");
        assert_eq!(fallback["Command"], r"C:\Edge\msedge.exe");
        assert_eq!(fallback["ManualOverride"], false);
        let defaults = value["Defaults"].as_array().expect("defaults");
        assert!(defaults.iter().any(|rule| {
            rule["Type"] == "Default"
                && rule["Browser"] == "Microsoft Edge"
                && rule["Action"] == "Open"
        }));
        assert_eq!(value["AlwaysAskWithoutDefault"], false);
        assert_eq!(
            browser_picker_settings_fallback(&output).as_deref(),
            Some("Microsoft Edge")
        );
        assert!(browser_picker_settings_configured(&output));

        let chrome = FallbackBrowser {
            id: "Google Chrome".into(),
            name: "Google Chrome".into(),
            command: r"C:\Chrome\chrome.exe".into(),
        };
        let again = configure_browser_picker_settings(
            Some(&output),
            r"C:\Tools\DevBridge\devbridge.exe",
            Some(&chrome),
        )
        .expect("existing fallback");
        let value: serde_json::Value = serde_json::from_str(&again).expect("json");
        assert!(
            value["Defaults"]
                .as_array()
                .unwrap()
                .iter()
                .any(|rule| rule["Type"] == "Default" && rule["Browser"] == "Microsoft Edge"),
            "the configured fallback wins over a later default browser"
        );
    }
}
