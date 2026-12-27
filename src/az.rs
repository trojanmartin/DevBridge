//! Azure CLI environment detection.
//!
//! The CLI is **not** an Azure DevOps data source. DevBridge uses it only to discover the local
//! installation/sign-in state, read the optional default organization, and (in [`crate::az_rest`])
//! mint a short-lived OAuth token when the user selects the Azure CLI credential source. All
//! Azure DevOps data is read through the REST API; a saved personal access token is the alternate
//! credential.
//!
//! Every process invocation goes through [`Az::run_raw`], which captures output, enforces a
//! timeout, and classifies failures. Credentials stay with the Azure CLI; this module never
//! stores or forwards tokens.

use std::ffi::OsString;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::model::{Environment, Me, Org, now_iso};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Clone, Debug)]
pub struct Az {
    program: PathBuf,
}

#[derive(Clone, Debug)]
enum AzError {
    NotInstalled,
    NotLoggedIn(String),
    Timeout(String),
    Malformed(String),
    Command(String),
    Io(String),
}

impl AzError {
    fn message(&self) -> String {
        match self {
            AzError::NotInstalled => {
                "Azure CLI (`az`) was not found. Install it and reopen DevBridge.".into()
            }
            AzError::NotLoggedIn(m) => {
                format!("Azure CLI is not signed in. Run `az login` in a terminal. {m}")
            }
            AzError::Timeout(m) => format!("The Azure CLI timed out. {m}"),
            AzError::Malformed(m) => format!("Azure CLI returned unexpected output. {m}"),
            AzError::Command(m) => m.clone(),
            AzError::Io(m) => format!("Could not start the Azure CLI. {m}"),
        }
    }
}

impl Az {
    /// Locate `az` on PATH (or use `DEBRIDGE_AZ` for a custom binary).
    pub fn detect() -> Option<Az> {
        if let Ok(path) = std::env::var("DEBRIDGE_AZ")
            && !path.trim().is_empty()
        {
            return Some(Az {
                program: PathBuf::from(path),
            });
        }
        find_on_path(if cfg!(windows) { "az.cmd" } else { "az" })
            .or_else(|| find_on_path("az.exe"))
            .or_else(|| find_on_path("az"))
            .map(|program| Az { program })
    }

    /// Probe the toolchain without ever mutating the user's configuration.
    ///
    /// Only installation and sign-in state are collected. Default organization/project values
    /// are read from the local DevOps extension config file when present.
    pub fn probe_environment() -> Environment {
        let mut env = Environment {
            checked_at: now_iso(),
            ..Environment::default()
        };
        let Some(az) = Az::detect() else {
            env.error = Some("Azure CLI (`az`) was not found on PATH.".into());
            return env;
        };

        match az.run_raw(&["--version".into()], Duration::from_secs(20)) {
            Ok(text) => {
                env.installed = true;
                env.version = text
                    .lines()
                    .find(|l| l.to_ascii_lowercase().contains("azure-cli"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .map(str::to_string);
            }
            Err(err) => {
                env.error = Some(err.message());
                return env;
            }
        }

        match az.run_json(&["account".to_string(), "show".to_string()]) {
            Ok(value) => {
                env.logged_in = true;
                let name = value
                    .get("user")
                    .and_then(|u| opt_s(u, "name"))
                    .unwrap_or_default();
                if !name.is_empty() {
                    env.user = Some(Me {
                        id: String::new(),
                        display_name: name.clone(),
                        unique_name: name,
                    });
                }
            }
            Err(err) => {
                env.error = Some(err.message());
            }
        }

        let (default_org, default_project) = devops_defaults();
        env.default_org = default_org;
        env.default_project = default_project;

        env
    }

    fn run_json(&self, args: &[String]) -> Result<Value, AzError> {
        let mut args = args.to_vec();
        args.push("--only-show-errors".into());
        args.push("-o".into());
        args.push("json".into());
        let text = self.run_raw(&args, DEFAULT_TIMEOUT)?;
        let text = text.trim();
        if text.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(text).map_err(|err| {
            let snippet: String = text.chars().take(240).collect();
            AzError::Malformed(format!("{err}. Output started with: {snippet}"))
        })
    }

    fn run_raw(&self, args: &[String], timeout: Duration) -> Result<String, AzError> {
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("AZURE_CORE_ONLY_SHOW_ERRORS", "true")
            .env("AZURE_CORE_NO_COLOR", "true")
            .env("AZURE_EXTENSION_USE_DYNAMIC_INSTALL", "no")
            .env("NO_COLOR", "1");

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }

        let mut child = command.spawn().map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => AzError::NotInstalled,
            _ => AzError::Io(err.to_string()),
        })?;
        // Drain both pipes while the process runs: a large JSON list would otherwise fill the
        // pipe buffer, block the CLI on write, and look like a timeout.
        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let out_reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(pipe) = stdout_pipe.as_mut() {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        });
        let err_reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(pipe) = stderr_pipe.as_mut() {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        });
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_reader.join();
                    let _ = err_reader.join();
                    let shown = args.iter().take(4).cloned().collect::<Vec<_>>().join(" ");
                    return Err(AzError::Timeout(format!(
                        "`az {shown} …` took longer than {}s.",
                        timeout.as_secs()
                    )));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(40)),
                Err(err) => return Err(AzError::Io(err.to_string())),
            }
        };

        let stdout = String::from_utf8_lossy(&out_reader.join().unwrap_or_default()).to_string();
        let stderr = String::from_utf8_lossy(&err_reader.join().unwrap_or_default()).to_string();
        if status.success() {
            return Ok(stdout);
        }
        Err(classify_error(&stderr, status.code()))
    }
}

fn classify_error(stderr: &str, code: Option<i32>) -> AzError {
    let lowered = stderr.to_ascii_lowercase();
    let message = clean_error(stderr);
    if lowered.contains("az login")
        || lowered.contains("aadsts")
        || lowered.contains("not logged in")
        || lowered.contains("failed to authenticate")
        || lowered.contains("please run 'az login'")
    {
        return AzError::NotLoggedIn(message);
    }
    if lowered.contains("command not found") || lowered.contains("not recognized") {
        return AzError::NotInstalled;
    }
    AzError::Command(if message.is_empty() {
        format!("Azure CLI exited with status {}", code.unwrap_or(1))
    } else {
        message
    })
}

fn clean_error(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("WARNING:"))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let error_line = lines
        .iter()
        .rev()
        .find(|l| l.starts_with("ERROR:"))
        .copied();
    let line = error_line.or_else(|| lines.last().copied()).unwrap_or("");
    let line = line.strip_prefix("ERROR:").unwrap_or(line).trim();
    if line.chars().count() > 400 {
        let mut s: String = line.chars().take(400).collect();
        s.push('…');
        s
    } else {
        line.to_string()
    }
}

/// Default organization/project written by the DevOps CLI extension's local configuration.
///
/// This reads the extension's config file directly instead of running `az devops configure`, so
/// no `az devops` command is reachable. Missing files are normal and simply mean no defaults.
pub(crate) fn devops_defaults() -> (Option<String>, Option<String>) {
    let Some(path) = devops_config_path() else {
        return (None, None);
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return (None, None);
    };
    parse_devops_defaults(&text)
}

fn devops_config_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("AZURE_DEVOPS_EXT_CONFIG_DIR") {
        return Some(PathBuf::from(dir).join("config"));
    }
    if let Some(dir) = std::env::var_os("AZURE_CONFIG_DIR") {
        return Some(PathBuf::from(dir).join("azuredevops").join("config"));
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(
        PathBuf::from(home)
            .join(".azure")
            .join("azuredevops")
            .join("config"),
    )
}

fn parse_devops_defaults(text: &str) -> (Option<String>, Option<String>) {
    let mut in_defaults = false;
    let mut org = None;
    let mut project = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') {
            in_defaults = line.eq_ignore_ascii_case("[defaults]");
            continue;
        }
        if !in_defaults {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').trim();
        if value.is_empty() {
            continue;
        }
        match key.trim().to_ascii_lowercase().as_str() {
            "organization" => org = Some(value.to_string()),
            "project" => project = Some(value.to_string()),
            _ => {}
        }
    }
    (org, project)
}

fn opt_s(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

pub fn org_name_from_url(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("https://dev.azure.com/") {
        return rest.split('/').next().unwrap_or(rest).to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("http://dev.azure.com/") {
        return rest.split('/').next().unwrap_or(rest).to_string();
    }
    if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        && let Some(host) = rest.split('/').next()
    {
        if let Some(name) = host.strip_suffix(".visualstudio.com") {
            return name.to_string();
        }
        return host.to_string();
    }
    trimmed.to_string()
}

/// The Azure DevOps portal root. The Organization step prefills this for personal access token
/// sign-in so the user appends their organization name; on its own it names no organization, so
/// [`normalize_org`] rejects it instead of attempting a fetch.
pub const DEVOPS_BASE_URL: &str = "https://dev.azure.com/";

/// Accept `name`, `https://dev.azure.com/name`, or `https://name.visualstudio.com`.
pub fn normalize_org(input: &str) -> Result<Org, String> {
    let input = input.trim().trim_end_matches('/');
    if input.is_empty() {
        return Err("Enter an organization name or URL.".into());
    }
    if input.contains(char::is_whitespace) {
        return Err("Organization names cannot contain spaces.".into());
    }
    let host = input
        .strip_prefix("https://")
        .or_else(|| input.strip_prefix("http://"))
        .unwrap_or(input);
    if host.eq_ignore_ascii_case("dev.azure.com") {
        return Err("Enter your organization name, for example `contoso`.".into());
    }
    let (name, url) = if let Some(rest) = input
        .strip_prefix("https://dev.azure.com/")
        .or_else(|| input.strip_prefix("http://dev.azure.com/"))
    {
        let name = rest.split('/').next().unwrap_or_default().to_string();
        (
            name,
            format!("https://dev.azure.com/{}", rest.trim_end_matches('/')),
        )
    } else if input.starts_with("https://") || input.starts_with("http://") {
        let host_start = input.find("//").map(|i| i + 2).unwrap_or(0);
        let host = input[host_start..].split('/').next().unwrap_or_default();
        if host.is_empty() {
            return Err("That URL does not name an organization.".into());
        }
        let name = host
            .strip_suffix(".visualstudio.com")
            .unwrap_or(host)
            .to_string();
        (name, input.to_string())
    } else {
        if input.contains('/') {
            return Err("Enter an organization name such as `contoso`, not a path.".into());
        }
        let name = input.to_string();
        (name.clone(), format!("https://dev.azure.com/{name}"))
    };

    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(
            "That organization name contains characters Azure DevOps does not allow.".into(),
        );
    }
    Ok(Org { name, url })
}

/// Locate a CLI executable. Finder-launched macOS apps inherit a minimal `PATH`, so also check
/// the usual Homebrew, system and per-user install locations before giving up.
pub(crate) fn find_on_path(binary: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    if cfg!(target_os = "macos") {
        dirs.extend(
            ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"]
                .into_iter()
                .map(PathBuf::from),
        );
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".azure/bin"));
        dirs.push(home.join("bin"));
    }
    if cfg!(windows) {
        if let Some(program_files) = std::env::var_os("ProgramFiles") {
            dirs.push(
                PathBuf::from(program_files)
                    .join("Microsoft SDKs")
                    .join("Azure")
                    .join("CLI2")
                    .join("wbin"),
            );
        }
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(
                PathBuf::from(local_app_data)
                    .join("Microsoft")
                    .join("WindowsApps"),
            );
        }
    }
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|dir| seen.insert(dir.clone()));
    let extensions: Vec<OsString> = if cfg!(windows) {
        std::env::var_os("PATHEXT")
            .map(|v| {
                v.to_string_lossy()
                    .split(';')
                    .map(|s| OsString::from(s.to_ascii_lowercase()))
                    .collect()
            })
            .unwrap_or_else(|| {
                vec![
                    OsString::from(".exe"),
                    OsString::from(".cmd"),
                    OsString::from(".bat"),
                ]
            })
    } else {
        vec![OsString::new()]
    };
    for dir in dirs {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
        if !binary.contains('.') {
            for ext in &extensions {
                if ext.is_empty() {
                    continue;
                }
                let candidate = dir.join(format!("{binary}{}", ext.to_string_lossy()));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn org_inputs_normalize_to_a_name_and_url() {
        assert_eq!(
            normalize_org("contoso").unwrap(),
            Org::new("contoso", "https://dev.azure.com/contoso")
        );
        assert_eq!(
            normalize_org("https://dev.azure.com/contoso/").unwrap(),
            Org::new("contoso", "https://dev.azure.com/contoso")
        );
        assert_eq!(
            normalize_org("https://contoso.visualstudio.com").unwrap(),
            Org::new("contoso", "https://contoso.visualstudio.com")
        );
        assert!(normalize_org("two words").is_err());
        assert!(normalize_org("").is_err());
    }

    #[test]
    fn bare_devops_base_url_is_not_an_organization() {
        for input in [
            "https://dev.azure.com",
            "https://dev.azure.com/",
            "http://dev.azure.com/",
        ] {
            let error = normalize_org(input).expect_err("the base URL names no organization");
            assert!(
                error.contains("organization name"),
                "unexpected error for {input}: {error}"
            );
        }
    }

    #[test]
    fn org_names_are_read_from_urls() {
        assert_eq!(
            org_name_from_url("https://dev.azure.com/contoso"),
            "contoso"
        );
        assert_eq!(
            org_name_from_url("https://contoso.visualstudio.com/"),
            "contoso"
        );
    }

    #[test]
    fn devops_defaults_are_read_from_the_local_extension_config() {
        let text = "[defaults]\norganization = https://dev.azure.com/contoso\nproject = Platform\n";
        assert_eq!(
            parse_devops_defaults(text),
            (
                Some("https://dev.azure.com/contoso".into()),
                Some("Platform".into())
            )
        );
        assert_eq!(
            parse_devops_defaults("[other]\norganization = ignored\n"),
            (None, None)
        );
    }
}
