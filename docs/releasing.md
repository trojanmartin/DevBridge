# Releasing DevBridge

Releases are built by [`.github/workflows/release.yml`](../.github/workflows/release.yml)
and published as GitHub Releases. The release tag and asset names are a stable
contract for the in-app updater. The pipeline publishes both the macOS
Apple-silicon build and the Windows x64 build.

| Item | Value |
| --- | --- |
| Tag | `v{VERSION}` |
| Version | The exact `version` in `Cargo.toml` |
| macOS asset | `DevBridge-{VERSION}-macos-arm64.zip` |
| Windows installer | `DevBridge-{VERSION}-windows-x64-setup.exe` |
| Windows portable | `DevBridge-{VERSION}-windows-x64.zip` |
| Checksums | `SHA256SUMS.txt` (all assets) |

The macOS zip contains `DevBridge.app/` at its root (bundle id
`com.trojanmartin.devbridge`, executable `devbridge`). It is ad-hoc signed but not
Developer ID signed or notarized. The Windows installer is a per-user Inno
Setup build that installs `DevBridge.exe`, creates shortcuts and registers the
`devbridge://` scheme. The portable zip contains `DevBridge.exe` and
`README-WINDOWS.txt` at its root. Neither Windows artifact is Authenticode
signed.

## Cut a release from a tag

1. Bump `version` in `Cargo.toml`.
2. Refresh `Cargo.lock` so the locked build sees the new package version:

   ```sh
   cargo check
   ```

3. Commit both files and push the commit.
4. Create and push an annotated tag matching the version exactly:

   ```sh
   git tag -a v0.2.0 -m "DevBridge 0.2.0"
   git push origin v0.2.0
   ```

The workflow validates that the pushed tag is exactly `v` plus the
`Cargo.toml` version. A mismatch fails in the prepare job before anything is
built or published.

## Run the workflow manually

From **Actions → Release → Run workflow**, enter the version **without** the
`v` prefix (for example `0.2.0`). It must match `Cargo.toml`, or the prepare job
fails. On success the workflow creates the `v{VERSION}` tag at the selected
commit and publishes the release. No tag has to be pushed first.

The same run can be started from the GitHub CLI:

```sh
gh workflow run release.yml -f version=0.2.0
```

## What gets published

- GitHub Release title: `DevBridge {VERSION}`
- Body: brief AI-generated highlights followed by concise macOS and Windows install notes
- `DevBridge-{VERSION}-macos-arm64.zip`
- `DevBridge-{VERSION}-windows-x64-setup.exe`
- `DevBridge-{VERSION}-windows-x64.zip`
- `SHA256SUMS.txt` with a `<sha256>  <filename>` line for every asset

Versions containing `-` (for example `0.2.0-beta.1`) are marked as
pre-releases and are not marked latest. Stable versions are marked latest.

Re-running the workflow for an existing release uploads the assets again with
`--clobber` and refreshes the release notes, so a failed asset upload can be
retried safely.

## Release notes

The release job checks out the full history, installs the OpenCode CLI and runs
`scripts/generate-release-notes.sh TAG VERSION dist/release-notes.md`. The
script summarizes the non-merge commits since the previous `v*` tag with
OpenCode's free `opencode/deepseek-v4.1-flash-free` model (DeepSeek V4.1 Flash),
producing a short bullet list. It uses a clean temporary HOME with no API key or
secret, and falls back to a bounded commit-subject summary if OpenCode fails or
returns no bullet list. The notes file is then passed to `gh release create
--notes-file` or `gh release edit --notes-file`, without GitHub's generated
commit list.

DevBridge shows the release notes in the update prompt before installation and
once after restarting into a newly installed version (`whats-new-modal`). The
first launch on a new version restores the release body saved when an in-app
update is staged, or fetches the matching public `v{VERSION}` release from
GitHub through the normal background/poll path for a manual update.

## Local packaging

The workflow builds once and then runs the packaging scripts with
`DEBRIDGE_SKIP_BUILD=1`:

```sh
cargo build --release --locked
DEBRIDGE_VERSION=0.2.0 DEBRIDGE_SKIP_BUILD=1 ./scripts/package-macos.sh
```

On Windows, run the PowerShell packaging scripts:

```powershell
cargo build --release --locked
$env:DEBRIDGE_VERSION = "0.2.0"
$env:DEBRIDGE_SKIP_BUILD = "1"
./scripts/package-windows.ps1
./scripts/package-windows-installer.ps1
```

The installer script requires Inno Setup 6 (`choco install innosetup -y`) and
runs after the portable package so the installed README is available.

Both scripts write to `dist/` by default and print the produced zip path.
`dist/` is ignored by Git. `package-macos.sh` creates `DevBridge.app` under
`dist/`; it does not install anything and does not touch the developer beta in
`~/Applications`. Install the packaged macOS app with:

```sh
./scripts/install-macos.sh
```

`package-macos.sh` unregisters its produced `dist/DevBridge.app` after
packaging/signing so the dist artifact cannot stay the active handler.
`install-macos.sh` installs `dist/DevBridge.app` to `/Applications/DevBridge.app`,
unregisters stale Launch Services registrations for `dist/` copies with
`com.trojanmartin.devbridge`, and registers the installed bundle. Installed
macOS bundles also re-register themselves with `lsregister -f` on startup, while
`dist/` and `target/` artifact launches unregister their own path and never
register over the installed app.
`package-windows.ps1` creates `DevBridge.exe` and `README-WINDOWS.txt` under
`dist/`.

## Signing caveats

The macOS app is ad-hoc signed, not Developer ID signed or notarized. Users may
need to bypass Gatekeeper on first launch; the release notes explain the
prompt. The Windows installer and executable are not Authenticode signed, so
SmartScreen may warn on first launch. The updater treats downloads as
untrusted-over-the-wire and relies on the release's `SHA256SUMS.txt` (or the
GitHub HTTPS origin), not on OS code-signing identity.
