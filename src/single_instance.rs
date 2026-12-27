//! Single-instance identity, launch-argument classification and macOS handoff.
//!
//! Windows and Linux use Rune's `single_instance` (named pipe / Unix socket). On macOS Rune's
//! `single_instance` is a no-op for an executable inside an `.app` bundle because Launch Services
//! normally keeps a bundle to one process and delivers `devbridge://` links through Apple Events.
//! That leaves two gaps:
//!
//! - a direct invocation of `DevBridge.app/Contents/MacOS/devbridge URL` bypasses Launch Services,
//!   gets no Apple Event, and starts a second window (and Rune skips launch-argument links for
//!   bundled macOS binaries);
//! - `open -n` or a second copy of the same bundle can start another Launch Services instance
//!   unless the bundle sets `LSMultipleInstancesProhibited`.
//!
//! DevBridge therefore claims its own per-user Unix socket for normal macOS launches, forwards
//! the second launch's arguments to the first process and exits before Rune creates an app or
//! window. The bundle also prohibits multiple Launch Services instances and declares its URL
//! schemes in `Info.plist`. Headless/dev launches never claim or contact the socket.

#[cfg(any(target_os = "macos", test))]
use std::ffi::OsString;

/// Default instance id, also used on Windows and Linux.
pub const DEFAULT_INSTANCE_ID: &str = "com.trojanmartin.devbridge";

/// URL schemes DevBridge opens for itself. Keep in sync with the macOS `Info.plist` packaging.
pub const LINK_SCHEMES: [&str; 3] = ["devbridge", "http", "https"];

/// The id for this process: an explicit `DEBRIDGE_INSTANCE_ID` wins, then a packaged macOS
/// bundle's `CFBundleIdentifier`, then [`DEFAULT_INSTANCE_ID`].
pub fn resolve_instance_id(env_override: Option<&str>, bundle_id: Option<&str>) -> String {
    env_override
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| bundle_id.map(str::trim).filter(|value| !value.is_empty()))
        .unwrap_or(DEFAULT_INSTANCE_ID)
        .to_string()
}

/// The `.app` bundle containing `<bundle>.app/Contents/MacOS/<exe>`, if any.
#[cfg(any(target_os = "macos", test))]
pub fn bundle_of_executable(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let macos = exe
        .parent()
        .filter(|parent| parent.file_name().is_some_and(|name| name == "MacOS"))?;
    let contents = macos
        .parent()
        .filter(|parent| parent.file_name().is_some_and(|name| name == "Contents"))?;
    let bundle = contents.parent()?;
    bundle
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
        .then(|| bundle.to_path_buf())
}

/// A `<key>KEY</key><string>VALUE</string>` entry from an XML property list. The packaged
/// `Info.plist` files are generated XML, so a small scan avoids spawning `plutil` in `main`.
#[cfg(any(target_os = "macos", test))]
pub fn plist_string_value(plist: &str, key: &str) -> Option<String> {
    let key_tag = format!("<key>{key}</key>");
    let start = plist.find(&key_tag)? + key_tag.len();
    let rest = &plist[start..];
    let value_start = rest.find("<string>")? + "<string>".len();
    let rest = &rest[value_start..];
    let value_end = rest.find("</string>")?;
    let value = rest[..value_end].trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// The bundle id from the `Info.plist` of the `.app` containing `exe`, when readable.
#[cfg(target_os = "macos")]
pub fn bundle_id_of_executable(exe: &std::path::Path) -> Option<String> {
    let bundle = bundle_of_executable(exe)?;
    let plist = std::fs::read_to_string(bundle.join("Contents/Info.plist")).ok()?;
    plist_string_value(&plist, "CFBundleIdentifier")
}

/// Whether `arg` is a link on one of [`LINK_SCHEMES`], case-insensitively.
#[cfg(any(target_os = "macos", test))]
pub fn is_link_arg(arg: &str) -> bool {
    let Some((scheme, _)) = arg.split_once("://") else {
        return false;
    };
    LINK_SCHEMES
        .iter()
        .any(|known| known.eq_ignore_ascii_case(scheme))
}

/// The links among launch arguments, in order.
#[cfg(any(target_os = "macos", test))]
pub fn links_in_args<I, S>(args: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter()
        .map(|arg| arg.as_ref().to_string())
        .filter(|arg| is_link_arg(arg))
        .collect()
}

/// The links among non-UTF-8-safe OS arguments, in order.
#[cfg(any(target_os = "macos", test))]
pub fn links_in_os_args<I>(args: I) -> Vec<String>
where
    I: IntoIterator<Item = OsString>,
{
    links_in_args(args.into_iter().filter_map(|arg| arg.into_string().ok()))
}

/// A launch forwarded from a second process.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg(any(target_os = "macos", test))]
pub struct Received {
    /// Links to open, in launch order.
    pub links: Vec<String>,
    /// No link was carried: bring the running window forward.
    pub reopen: bool,
}

#[cfg(any(target_os = "macos", test))]
impl Received {
    pub fn from_args<I>(args: I) -> Self
    where
        I: IntoIterator<Item = OsString>,
    {
        let links = links_in_os_args(args);
        Self {
            reopen: links.is_empty(),
            links,
        }
    }
}

#[cfg(target_os = "macos")]
type Receiver = fn(Received);

#[cfg(target_os = "macos")]
struct ReceiverSlot {
    callback: Option<Receiver>,
    pending: Vec<Received>,
}

#[cfg(target_os = "macos")]
static RECEIVER: std::sync::Mutex<ReceiverSlot> = std::sync::Mutex::new(ReceiverSlot {
    callback: None,
    pending: Vec::new(),
});

/// Installs the main-thread delivery callback. Any secondary launch received before this point
/// is delivered immediately, in order.
#[cfg(target_os = "macos")]
pub fn set_receiver(callback: Receiver) {
    let pending = {
        let mut slot = RECEIVER.lock().unwrap_or_else(|error| error.into_inner());
        slot.callback = Some(callback);
        std::mem::take(&mut slot.pending)
    };
    for launch in pending {
        callback(launch);
    }
}

#[cfg(target_os = "macos")]
fn deliver_received(launch: Received) {
    let mut slot = RECEIVER.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(callback) = slot.callback {
        drop(slot);
        callback(launch);
    } else {
        slot.pending.push(launch);
    }
}

/// Keeps the first process's instance socket until normal exit.
#[derive(Default)]
pub struct InstanceGuard {
    #[cfg(target_os = "macos")]
    socket: Option<(std::path::PathBuf, u64)>,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some((path, inode)) = self.socket.take() {
            use std::os::unix::fs::MetadataExt;
            if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.ino() == inode) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// Result of the normal-launch single-instance step.
#[cfg(target_os = "macos")]
pub enum Claim {
    /// This process is the app's one instance; keep the guard until exit.
    First(InstanceGuard),
    /// Another instance accepted this launch's arguments; exit before creating the app.
    Forwarded,
}

/// What Launch Services registration work a bundle path is allowed to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(target_os = "macos", test))]
pub enum BundleRegistrationAction {
    /// Installed `/Applications` or `~/Applications` bundle: re-register it so it is the active
    /// `devbridge://` handler.
    RegisterInstalled,
    /// A `dist/` or `target/` development artifact: never register it; drop any registration for
    /// this exact path so it cannot beat the installed copy.
    UnregisterDevArtifact,
    /// Anywhere else (for example a temporary/test bundle): leave Launch Services alone.
    None,
}

/// Classifies a macOS app bundle path for startup registration self-heal. Only `/Applications`
/// and `$HOME/Applications` are installed locations; `dist/` and `target/` trees are dev
/// artifacts; everything else is left untouched.
#[cfg(any(target_os = "macos", test))]
pub fn bundle_registration_action(
    bundle: &std::path::Path,
    home: Option<&std::path::Path>,
) -> BundleRegistrationAction {
    let parent = bundle.parent();
    let installed = parent == Some(std::path::Path::new("/Applications"))
        || home.is_some_and(|home| parent == Some(home.join("Applications").as_path()));
    if installed {
        return BundleRegistrationAction::RegisterInstalled;
    }
    let dev_artifact = bundle.components().any(|component| {
        component.as_os_str().to_str().is_some_and(|name| {
            name.eq_ignore_ascii_case("dist") || name.eq_ignore_ascii_case("target")
        })
    });
    if dev_artifact {
        BundleRegistrationAction::UnregisterDevArtifact
    } else {
        BundleRegistrationAction::None
    }
}

/// Sanitizes an instance id into a socket filename component.
#[cfg(any(target_os = "macos", test))]
pub fn socket_filename(id: &str) -> String {
    let mut filename = String::from("devbridge-instance-");
    for character in id.chars() {
        filename.push(
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '-'
            },
        );
    }
    filename.push_str(".sock");
    filename
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    const MAGIC: &[u8; 4] = b"DBG1";
    const ANSWER_WITHIN: Duration = Duration::from_millis(50);
    const REACH_FOR: Duration = Duration::from_secs(5);
    const MAX_MESSAGE: usize = 1 << 20;
    const MAX_ARGS: usize = 256;
    const UNIX_PATH_MAX: usize = 103;
    const ACCEPTED: u8 = b'A';

    /// The instance id for this macOS process: `DEBRIDGE_INSTANCE_ID`, else the enclosing app
    /// bundle's `CFBundleIdentifier`, else [`DEFAULT_INSTANCE_ID`].
    pub fn instance_id() -> String {
        let env_override = std::env::var("DEBRIDGE_INSTANCE_ID").ok();
        let bundle_id = std::env::current_exe()
            .ok()
            .and_then(|exe| bundle_id_of_executable(&exe));
        resolve_instance_id(env_override.as_deref(), bundle_id.as_deref())
    }

    /// Whether this executable lives inside an `.app` bundle. Bundled macOS launches get links
    /// through Apple Events; unbundled ones get them through Rune's launch-argument path.
    pub fn executable_is_bundled() -> bool {
        std::env::current_exe()
            .ok()
            .is_some_and(|exe| bundle_of_executable(&exe).is_some())
    }

    fn current_bundle_action() -> Option<(PathBuf, BundleRegistrationAction)> {
        let exe = std::env::current_exe().ok()?;
        let bundle = bundle_of_executable(&exe)?;
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let action = bundle_registration_action(&bundle, home.as_deref());
        Some((bundle, action))
    }

    fn run_lsregister(flag: &str, bundle: &Path) {
        let lsregister = Path::new(
            "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister",
        );
        if !lsregister.is_file() {
            return;
        }
        let _ = std::process::Command::new(lsregister)
            .arg(flag)
            .arg(bundle)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }

    /// Startup self-heal, first half: an installed `/Applications` or `~/Applications` bundle
    /// re-registers itself immediately with `lsregister -f`. A `dist/` or `target/` artifact is
    /// not registered here; returns true so the caller schedules its delayed unregister after
    /// AppKit's own Launch Services registration.
    pub fn begin_launch_services_self_heal() -> bool {
        let Some((bundle, action)) = current_bundle_action() else {
            return false;
        };
        match action {
            BundleRegistrationAction::RegisterInstalled => {
                run_lsregister("-f", &bundle);
                false
            }
            BundleRegistrationAction::UnregisterDevArtifact => true,
            BundleRegistrationAction::None => false,
        }
    }

    /// Startup self-heal, delayed half for dev artifacts: remove only this exact dist/target
    /// path from Launch Services after the running process was registered, so it cannot beat
    /// the installed app as the `devbridge://` handler.
    pub fn remove_dev_artifact_registration() {
        let Some((bundle, action)) = current_bundle_action() else {
            return;
        };
        if action == BundleRegistrationAction::UnregisterDevArtifact {
            run_lsregister("-u", &bundle);
        }
    }

    /// Claims the instance socket, or forwards this launch's arguments to the first process.
    pub fn claim_or_forward(id: &str, args: &[OsString]) -> Claim {
        let Some(path) = socket_path(id) else {
            return Claim::First(InstanceGuard::default());
        };
        let lock_path = path.with_extension("lock");
        let Ok(lock) = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
        else {
            return Claim::First(InstanceGuard::default());
        };
        if lock.lock().is_err() {
            return Claim::First(InstanceGuard::default());
        }
        let deadline = Instant::now() + REACH_FOR;
        loop {
            match UnixListener::bind(&path) {
                Ok(listener) => {
                    let inode = std::fs::symlink_metadata(&path)
                        .map(|meta| meta.ino())
                        .unwrap_or(0);
                    spawn_listener(listener);
                    drop(lock);
                    return Claim::First(InstanceGuard {
                        socket: Some((path, inode)),
                    });
                }
                Err(error) if error.kind() == ErrorKind::AddrInUse => {}
                Err(_) => return Claim::First(InstanceGuard::default()),
            }
            match send(&path, args) {
                Sent::Delivered => return Claim::Forwarded,
                Sent::Refused | Sent::Nobody => {
                    let _ = std::fs::remove_file(&path);
                }
                Sent::Gone if Instant::now() < deadline => {}
                Sent::Gone => return Claim::First(InstanceGuard::default()),
            }
        }
    }

    fn spawn_listener(listener: UnixListener) {
        let _ = std::thread::Builder::new()
            .name("devbridge-instance".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    stream.set_read_timeout(Some(Duration::from_secs(1))).ok();
                    let Some(args) = read_message(&mut stream) else {
                        continue;
                    };
                    let told = stream.write_all(&[ACCEPTED]).is_ok();
                    drop(stream);
                    if told {
                        deliver_received(Received::from_args(args));
                    }
                }
            });
    }

    enum Sent {
        Delivered,
        Gone,
        Refused,
        Nobody,
    }

    fn send(path: &Path, args: &[OsString]) -> Sent {
        let deadline = Instant::now() + ANSWER_WITHIN;
        let mut stream = match UnixStream::connect(path) {
            Ok(stream) => stream,
            Err(error) if error.kind() == ErrorKind::ConnectionRefused => return Sent::Refused,
            Err(error) if error.kind() == ErrorKind::NotFound => return Sent::Gone,
            Err(_) => return Sent::Nobody,
        };
        let left = || {
            Some(
                deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
            )
        };
        stream.set_write_timeout(left()).ok();
        let mut answer = [0u8; 1];
        let answered = stream.write_all(&encode_args(args)).is_ok() && {
            stream.set_read_timeout(left()).ok();
            stream.read_exact(&mut answer).is_ok()
        };
        match (answered, answer[0]) {
            (true, ACCEPTED) => Sent::Delivered,
            _ => Sent::Nobody,
        }
    }

    pub(super) fn read_message(stream: &mut UnixStream) -> Option<Vec<OsString>> {
        let mut header = [0u8; 8];
        stream.read_exact(&mut header).ok()?;
        if &header[..4] != MAGIC {
            return None;
        }
        let len = u32::from_le_bytes(header[4..8].try_into().ok()?) as usize;
        if len > MAX_MESSAGE {
            return None;
        }
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).ok()?;
        decode_args_body(&body)
    }

    pub(super) fn encode_args(args: &[OsString]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&(args.len() as u32).to_le_bytes());
        for arg in args {
            let bytes = arg.as_bytes();
            body.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            body.extend_from_slice(bytes);
        }
        let mut message = Vec::with_capacity(8 + body.len());
        message.extend_from_slice(MAGIC);
        message.extend_from_slice(&(body.len() as u32).to_le_bytes());
        message.extend_from_slice(&body);
        message
    }

    pub(super) fn decode_args_body(body: &[u8]) -> Option<Vec<OsString>> {
        let mut cursor = 0usize;
        let count = read_u32(body, &mut cursor)? as usize;
        if count > MAX_ARGS {
            return None;
        }
        let mut args = Vec::with_capacity(count);
        for _ in 0..count {
            let len = read_u32(body, &mut cursor)? as usize;
            let end = cursor.checked_add(len)?;
            if end > body.len() {
                return None;
            }
            args.push(OsString::from_vec(body[cursor..end].to_vec()));
            cursor = end;
        }
        (cursor == body.len()).then_some(args)
    }

    fn read_u32(body: &[u8], cursor: &mut usize) -> Option<u32> {
        let end = cursor.checked_add(4)?;
        let bytes = body.get(*cursor..end)?;
        *cursor = end;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    pub(super) fn socket_path(id: &str) -> Option<PathBuf> {
        let uid = current_uid()?;
        let dir = PathBuf::from("/tmp").join(format!("devbridge-{uid}"));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
        let meta = std::fs::symlink_metadata(&dir).ok()?;
        if !meta.is_dir() || meta.uid() != uid || meta.permissions().mode() & 0o077 != 0 {
            return None;
        }
        let path = dir.join(socket_filename(id));
        (path.as_os_str().as_bytes().len() <= UNIX_PATH_MAX).then_some(path)
    }

    fn current_uid() -> Option<u32> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos();
        let probe =
            std::env::temp_dir().join(format!("devbridge-uid-{}-{stamp}", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .ok()?;
        let uid = file.metadata().ok().map(|meta| meta.uid());
        let _ = std::fs::remove_file(&probe);
        uid
    }
}

#[cfg(target_os = "macos")]
pub use mac::{
    begin_launch_services_self_heal, claim_or_forward, executable_is_bundled, instance_id,
    remove_dev_artifact_registration,
};

#[cfg(not(target_os = "macos"))]
pub fn instance_id() -> String {
    let env_override = std::env::var("DEBRIDGE_INSTANCE_ID").ok();
    resolve_instance_id(env_override.as_deref(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_id_prefers_override_then_bundle_then_default() {
        assert_eq!(
            resolve_instance_id(Some("test.instance"), Some("com.example.app")),
            "test.instance"
        );
        assert_eq!(
            resolve_instance_id(Some("  "), Some("com.trojanmartin.devbridge.beta")),
            "com.trojanmartin.devbridge.beta"
        );
        assert_eq!(resolve_instance_id(None, None), DEFAULT_INSTANCE_ID);
        assert_eq!(resolve_instance_id(None, Some("")), DEFAULT_INSTANCE_ID);
    }

    #[test]
    fn link_args_match_only_declared_schemes() {
        let links = links_in_args([
            "--scene",
            "devbridge://open?url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_git%2FCatalog",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915",
            "HTTP://dev.azure.com/contoso/Platform/_git/Catalog",
            "https://example.com/not-a-declared-link?ignored=yes",
            "ftp://example.com/file",
            "/tmp/file",
            "https://",
        ]);
        assert_eq!(
            links,
            vec![
                "devbridge://open?url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_git%2FCatalog",
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915",
                "HTTP://dev.azure.com/contoso/Platform/_git/Catalog",
                "https://example.com/not-a-declared-link?ignored=yes",
                "https://",
            ]
        );
        assert!(links_in_args(["--scene", "--snap", "/tmp/file"]).is_empty());
    }

    #[test]
    fn received_classifies_links_and_reopen() {
        let links = Received::from_args([
            OsString::from("devbridge://open?url=https%3A%2F%2Fdev.azure.com%2Fx%2F_y%2F_z"),
            OsString::from("--ignored"),
        ]);
        assert_eq!(links.links.len(), 1);
        assert!(!links.reopen);
        let reopen = Received::from_args([OsString::from("--ignored")]);
        assert!(reopen.links.is_empty());
        assert!(reopen.reopen);
    }

    #[test]
    fn executable_bundle_path_and_plist_id_are_extracted() {
        let exe = std::path::Path::new("/Applications/DevBridge Beta.app/Contents/MacOS/devbridge");
        assert_eq!(
            bundle_of_executable(exe),
            Some(std::path::PathBuf::from("/Applications/DevBridge Beta.app"))
        );
        assert_eq!(
            bundle_of_executable(std::path::Path::new("/tmp/target/debug/devbridge")),
            None
        );
        let plist = r#"<plist><dict><key>CFBundleIdentifier</key>
<string>com.trojanmartin.devbridge.beta</string></dict></plist>"#;
        assert_eq!(
            plist_string_value(plist, "CFBundleIdentifier").as_deref(),
            Some("com.trojanmartin.devbridge.beta")
        );
        assert_eq!(
            plist_string_value(plist, "LSMultipleInstancesProhibited"),
            None
        );
    }

    #[test]
    fn bundle_registration_targets_installed_bundles_and_rejects_dev_artifacts() {
        let home = std::path::Path::new("/Users/trojan");
        assert_eq!(
            bundle_registration_action(
                std::path::Path::new("/Applications/DevBridge.app"),
                Some(home)
            ),
            BundleRegistrationAction::RegisterInstalled
        );
        assert_eq!(
            bundle_registration_action(
                std::path::Path::new("/Users/trojan/Applications/DevBridge Beta.app"),
                Some(home)
            ),
            BundleRegistrationAction::RegisterInstalled
        );
        for dev in [
            "/Users/trojan/dev/DevBridge/dist/DevBridge.app",
            "/Users/trojan/dev/DevBridge/dist/DevBridge-0.5.1-dev-beta/DevBridge.app",
            "/Users/trojan/dev/DevBridge/dist/DevBridge Beta-0.5.1-dev-beta/DevBridge Beta.app",
            "/Users/trojan/dev/DevBridge/target/release/DevBridge.app",
        ] {
            assert_eq!(
                bundle_registration_action(std::path::Path::new(dev), Some(home)),
                BundleRegistrationAction::UnregisterDevArtifact,
                "{dev} must not register over the installed app"
            );
        }
        assert_eq!(
            bundle_registration_action(
                std::path::Path::new("/private/var/folders/tmp/DevBridge.app"),
                Some(home)
            ),
            BundleRegistrationAction::None
        );
        assert_eq!(
            bundle_registration_action(
                std::path::Path::new("/Users/trojan/Downloads/DevBridge.app"),
                Some(home)
            ),
            BundleRegistrationAction::None
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_installers_unregister_dist_and_register_the_installed_bundle() {
        for script in [
            include_str!("../scripts/install-macos.sh"),
            include_str!("../scripts/install-dev-beta.sh"),
        ] {
            let call = script
                .rfind("\nunregister_stale_dist_bundles\n")
                .expect("installer calls unregister_stale_dist_bundles");
            let register = script
                .find("\"$LSREGISTER\" -f \"$DEST\"")
                .expect("installer registers the installed bundle");
            assert!(
                call < register,
                "stale dist registrations must be removed before registering the installed bundle"
            );
            assert!(script.contains("\"$LSREGISTER\" -u \"$unique\""));
            assert!(script.contains("find \"$dist\" -type d -name '*.app' -prune"));
            assert!(script.contains("\"$LSREGISTER\" -dump"));
            assert!(script.contains("'identifier:'*)"));
            assert!(script.contains("\"$dist\"/*) stale+=(\"$current_path\")"));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_packaging_prevents_duplicate_instances_and_declares_url_schemes() {
        for script in [
            include_str!("../scripts/package-macos.sh"),
            include_str!("../scripts/build-dev-beta.sh"),
        ] {
            assert!(
                script.contains("<key>LSMultipleInstancesProhibited</key>\n  <true/>"),
                "macOS Info.plist must prohibit multiple Launch Services instances"
            );
            let schemes_start = script
                .find("<key>CFBundleURLSchemes</key>")
                .expect("CFBundleURLSchemes");
            let schemes_end = script[schemes_start..]
                .find("</array>")
                .map(|offset| schemes_start + offset)
                .expect("schemes array end");
            let schemes = &script[schemes_start..schemes_end];
            for scheme in LINK_SCHEMES {
                assert!(
                    schemes.contains(&format!("<string>{scheme}</string>")),
                    "macOS Info.plist must declare {scheme}://"
                );
            }
            assert!(
                script.contains("\"$LSREGISTER\" -u \"$APP\""),
                "packaging must unregister its dist bundle"
            );
        }
        let beta = include_str!("../scripts/build-dev-beta.sh");
        assert!(beta.contains("\"$LSREGISTER\" -u \"$STAGE/$APP_NAME.app\""));
    }

    #[test]
    fn socket_filename_sanitizes_instance_ids() {
        assert_eq!(
            socket_filename("com.trojanmartin.devbridge.beta"),
            "devbridge-instance-com.trojanmartin.devbridge.beta.sock"
        );
        assert_eq!(
            socket_filename("my id/with:odd chars"),
            "devbridge-instance-my-id-with-odd-chars.sock"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn argument_framing_round_trips_raw_os_strings() {
        use std::os::unix::ffi::OsStringExt;

        let args = vec![
            OsString::from("devbridge://open?url=https%3A%2F%2Fdev.azure.com%2Fa%2Fb"),
            OsString::from("--flag"),
            OsString::from(""),
            OsString::from_vec(vec![b'f', 0xff, b'o', b'o']),
        ];
        let encoded = mac::encode_args(&args);
        assert_eq!(&encoded[..4], b"DBG1");
        let len = u32::from_le_bytes(encoded[4..8].try_into().unwrap()) as usize;
        assert_eq!(len, encoded.len() - 8);
        assert_eq!(mac::decode_args_body(&encoded[8..]).unwrap(), args);

        let mut trailing = encoded[8..].to_vec();
        trailing.push(0);
        assert!(mac::decode_args_body(&trailing).is_none());
        assert!(mac::decode_args_body(b"bad").is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_socket_path_is_short_and_user_private() {
        use std::os::unix::fs::PermissionsExt;
        let path = mac::socket_path(&format!("com.example.path-test-{}", std::process::id()));
        let path = path.expect("socket path");
        assert!(path.as_os_str().len() <= 103);
        let dir = path.parent().expect("socket dir");
        let meta = std::fs::symlink_metadata(dir).expect("socket dir exists");
        assert!(meta.is_dir());
        assert_eq!(meta.permissions().mode() & 0o077, 0);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_socket_handoff_forwards_links_and_reopen() {
        use std::io::{Read, Write};
        use std::os::unix::net::{UnixListener, UnixStream};

        let tmp = std::path::PathBuf::from("/tmp").join(format!(
            "devbridge-instance-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("instance.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let got = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let got2 = got.clone();
        let thread = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let args = mac::read_message(&mut stream).unwrap();
                stream.write_all(b"A").unwrap();
                got2.lock().unwrap().push(Received::from_args(args));
            }
        });
        let send_once = |args: Vec<OsString>| {
            let mut stream = UnixStream::connect(&path).unwrap();
            stream.write_all(&mac::encode_args(&args)).unwrap();
            let mut answer = [0u8; 1];
            stream.read_exact(&mut answer).unwrap();
            assert_eq!(answer[0], b'A');
        };
        send_once(vec![OsString::from(
            "devbridge://open?url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform",
        )]);
        send_once(Vec::new());
        thread.join().unwrap();
        let received = got.lock().unwrap().clone();
        assert_eq!(received.len(), 2);
        assert_eq!(received[0].links.len(), 1);
        assert!(!received[0].reopen);
        assert!(received[1].links.is_empty());
        assert!(received[1].reopen);
        std::fs::remove_dir_all(&tmp).ok();
    }
}
