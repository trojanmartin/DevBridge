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
//! On Windows [Browser Tamer](https://www.aloneguid.uk/projects/bt/) is the router. DevBridge
//! registers the `devbridge://` scheme for the current user (`HKCU\Software\Classes\devbridge`),
//! detects and can install Browser Tamer through winget, and shows the custom-browser command a
//! Browser Tamer rule needs. Windows hands a `devbridge://` link to a new DevBridge process as a
//! launch argument, which Rune delivers to `App::on_open_url`.
//!
//! Only the platform-neutral stubs are reachable on other builds; the Finicky and Browser Tamer
//! helpers below are intentionally platform-specific.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::path::{Path, PathBuf};

pub const FINICKY_BUNDLE_ID: &str = "se.johnste.finicky";
pub const CONFIG_FILE: &str = ".finicky.js";
pub const MANAGED_MARKER: &str = "// Managed by DevBridge";

/// Browser Tamer's download page and winget package id.
pub const BROWSER_TAMER_URL: &str = "https://www.aloneguid.uk/projects/bt/";
#[cfg(windows)]
pub const BROWSER_TAMER_PACKAGE: &str = "aloneguid.bt";

/// The scheme both routers hand back to DevBridge.
#[cfg(windows)]
pub const DEVBRIDGE_SCHEME: &str = "devbridge";

/// The per-user registry class Windows stores the scheme under.
#[cfg(windows)]
const SCHEME_KEY: &str = r"Software\Classes\devbridge";

const FALLBACK_BROWSER: &str = "com.apple.Safari";
const BREW_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);
#[cfg(windows)]
const WINGET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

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
        "Browser Tamer"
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
        BROWSER_TAMER_URL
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
    /// Windows: the Browser Tamer executable, when installed.
    pub browser_tamer: Option<PathBuf>,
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
    DeepLinkStatus {
        supported: true,
        scheme_registered: scheme_registered(),
        browser_tamer: find_browser_tamer(),
        default_browser_name: default_browser_name().unwrap_or_else(|| "Unknown".into()),
        ..DeepLinkStatus::default()
    }
}

/// Register `devbridge://` for the current user. Browser Tamer rules open Azure DevOps links with
/// the command shown in Settings; no Browser Tamer config file is written.
#[cfg(windows)]
fn setup_windows(_fallback_browser: Option<&str>) -> Result<SetupOutcome, String> {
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

/// The command Browser Tamer runs for the DevBridge custom browser.
pub fn browser_tamer_command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\" \"%url%\"", exe.display()))
}

/// Install Browser Tamer with winget. Explicit user action only; runs off the UI thread.
#[cfg(windows)]
pub fn install_browser_tamer() -> Result<(), String> {
    if find_browser_tamer().is_some() {
        return Ok(());
    }
    let winget = find_on_path("winget.exe")
        .or_else(|| find_on_path("winget.cmd"))
        .ok_or_else(|| {
            "winget is required to install Browser Tamer. Install App Installer from the Microsoft \
             Store, then retry."
                .to_string()
        })?;
    let mut command = std::process::Command::new(winget);
    command.args([
        "install",
        "--id",
        BROWSER_TAMER_PACKAGE,
        "-e",
        "--silent",
        "--accept-package-agreements",
        "--accept-source-agreements",
    ]);
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000);
    let output = run_capture_with_timeout(command, WINGET_TIMEOUT, "winget")?;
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
        "winget could not install Browser Tamer.".into()
    } else {
        format!("winget could not install Browser Tamer:\n{detail}")
    })
}

#[cfg(not(windows))]
pub fn install_browser_tamer() -> Result<(), String> {
    Err("Browser Tamer is installed with winget on Windows only.".into())
}

/// Open Windows' Default apps page, scoped to Browser Tamer when the shell supports it, so the
/// user can make it the default browser (Windows does not allow apps to do this themselves).
#[cfg(windows)]
pub fn open_default_apps_settings() -> Result<(), String> {
    let target = "ms-settings:defaultapps?registeredAppUser=Browser%20Tamer";
    std::process::Command::new("explorer.exe")
        .arg(target)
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
fn find_browser_tamer() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DEBRIDGE_BROWSER_TAMER")
        && !path.is_empty()
    {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    find_on_path("bt.exe")
        .or_else(|| find_on_path("BrowserTamer.exe"))
        .or_else(|| {
            let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
            let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
            let program_files_x86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
            let mut candidates = Vec::new();
            if let Some(local) = local {
                candidates.push(local.join("Microsoft/WinGet/Links/bt.exe"));
                candidates.push(local.join("Programs/bt/bt.exe"));
                candidates.push(local.join("Programs/Browser Tamer/bt.exe"));
            }
            for root in program_files.into_iter().chain(program_files_x86) {
                candidates.push(root.join("Browser Tamer/bt.exe"));
                candidates.push(root.join("bt/bt.exe"));
            }
            candidates.into_iter().find(|path| path.is_file())
        })
}

#[cfg(windows)]
fn default_browser_name() -> Option<String> {
    use windows_registry::CURRENT_USER;

    let key = CURRENT_USER
        .open(r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice")
        .ok()?;
    let prog_id = key.get_string("ProgId").ok()?;
    Some(match browser_name_for_prog_id(&prog_id) {
        Some(name) => name.to_string(),
        None => prog_id,
    })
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
    } else if lowered.starts_with("bthtml") {
        Some("Browser Tamer")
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
        browser_tamer: None,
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
            assert_eq!(router_name(), "Browser Tamer");
            assert!(router_url().contains("bt"));
        }
    }

    #[test]
    fn browser_tamer_command_passes_the_url_placeholder() {
        let command = browser_tamer_command().expect("current exe");
        assert!(command.contains("\"%url%\""));
        assert!(command.trim_start().starts_with('"'));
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
        assert_eq!(browser_name_for_prog_id("BTHTML"), Some("Browser Tamer"));
        assert_eq!(browser_name_for_prog_id("SomethingElse"), None);
    }
}
