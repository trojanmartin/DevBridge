#!/usr/bin/env bash
# Generate concise DevBridge release notes with OpenCode's free DeepSeek V4.1 Flash model.
# Falls back to a bounded commit-subject summary when OpenCode is unavailable or returns no text.
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: $0 TAG VERSION OUTPUT" >&2
  exit 2
fi

tag="$1"
version="$2"
output="$3"
model="${OPENCODE_MODEL:-opencode/deepseek-v4.1-flash-free}"
opencode_bin="${OPENCODE_BIN:-opencode}"

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$script_dir/.."

previous=""
if git rev-parse --verify --quiet "refs/tags/$tag" >/dev/null; then
  previous="$(git describe --tags --abbrev=0 --match 'v*' "${tag}^" 2>/dev/null || true)"
else
  previous="$(git describe --tags --abbrev=0 --match 'v*' HEAD 2>/dev/null || true)"
fi

if [[ -n "$previous" ]]; then
  commits="$(git log --no-merges --format='%s' "${previous}..HEAD")"
else
  commits="$(git log --no-merges --max-count=40 --format='%s' HEAD)"
fi
commits="$(printf '%s\n' "$commits" | grep -vE '^Release [0-9]' | head -n 60 || true)"
if [[ -z "${commits//[[:space:]]/}" ]]; then
  commits="$(git log --no-merges --max-count=20 --format='%s' HEAD | grep -vE '^Release [0-9]' | head -n 60 || true)"
fi
commits="${commits:0:6000}"

prompt_changes="$(printf '%s\n' "$commits" | awk 'NF { print "- " $0 }')"
prompt="You write short, readable GitHub release notes for DevBridge, a desktop Azure DevOps client for macOS and Windows.
Summarize the user-facing changes in the commit list below as 3 to 5 concise Markdown bullet points.
Every line below is an actual commit message describing a change in this release.
Rules:
- Use '-' bullets only, one change per bullet, at most 18 words each.
- Return only the bullet list: no heading, no code fences, no commit hashes, no internal implementation detail.
- Never ask questions or mention missing data; summarize what is provided.
- Focus on what changed; never invent unrelated items or claim nothing changed.
- Skip version-bump commits and group similar fixes together.

Release tag: $tag
Commits:
$prompt_changes"

tmp="$(mktemp -d)"
cleanup() {
  rm -rf "$tmp"
}
trap cleanup EXIT

raw_file="$tmp/opencode.jsonl"
err_file="$tmp/opencode.err"
summary=""
mkdir -p "$tmp/home"
if [[ -n "${commits//[[:space:]]/}" ]] && command -v "$opencode_bin" >/dev/null 2>&1; then
  if (cd "$tmp" && \
    HOME="$tmp/home" \
    XDG_CONFIG_HOME="$tmp/home/.config" \
    XDG_DATA_HOME="$tmp/home/.local/share" \
    XDG_CACHE_HOME="$tmp/home/.cache" \
    XDG_STATE_HOME="$tmp/home/.local/state" \
    "$opencode_bin" run \
    --model "$model" \
    --format json \
    --archived \
    --title "DevBridge $version release notes" \
    "$prompt") >"$raw_file" 2>"$err_file"; then
    summary="$(python3 -c '
import json
import sys

parts = []
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        event = json.loads(line)
    except ValueError:
        continue
    if event.get("type") == "text":
        text = (event.get("part") or {}).get("text") or ""
        if text.strip():
            parts.append(text.strip())

bullets = []
for line in "\n".join(parts).splitlines():
    stripped = line.strip()
    if stripped.startswith(("- ", "* ", "• ")):
        body = stripped[2:].strip()
        if body:
            bullets.append("- " + body)
summary = "\n".join(bullets[:8])
if len(summary) > 1800:
    summary = summary[:1800].rstrip() + "…"
print(summary)
' < "$raw_file")"
  fi
fi

if [[ -z "${summary//[[:space:]]/}" ]]; then
  if [[ -n "${commits//[[:space:]]/}" ]]; then
    summary="$(printf '%s\n' "$commits" | awk 'NF { print "- " $0 }' | head -n 6)"
  else
    summary="- Maintenance and stability improvements."
  fi
  if [[ "${GITHUB_ACTIONS:-}" == "true" ]]; then
    echo "::warning::OpenCode release notes were unavailable; using the commit-summary fallback." >&2
    if [[ -s "$err_file" ]]; then
      tail -n 20 "$err_file" >&2 || true
    fi
  else
    echo "generate-release-notes: OpenCode unavailable; using commit summary fallback." >&2
  fi
fi

cat <<'EOF' >"$tmp/install.md"
## Install

**macOS** — download `DevBridge-__VERSION__-macos-arm64.zip`, unzip it and move `DevBridge.app` to Applications. Requires macOS 13 or newer. The build is unsigned: on first launch, right-click the app and choose Open, or run `xattr -dr com.apple.quarantine /Applications/DevBridge.app`.

**Windows** — run `DevBridge-__VERSION__-windows-x64-setup.exe` (per-user install with Start Menu/optional desktop shortcut and `devbridge://` registration), or unzip `DevBridge-__VERSION__-windows-x64.zip` and run `DevBridge.exe`. Requires 64-bit Windows 10 or newer. The build is unsigned; if SmartScreen warns, choose **More info** → **Run anyway** only after verifying the checksum.

**Sign in** with the Azure CLI (`az login`) or a personal access token in **Settings → Connections**. Verify downloads with:

```sh
shasum -a 256 -c SHA256SUMS.txt
```

DevBridge reads Azure DevOps through its REST API. OAuth tokens stay in memory; a saved personal access token stays in the OS credential store.
EOF
sed "s/__VERSION__/${version}/g" "$tmp/install.md" >"$tmp/install-rendered.md"

mkdir -p "$(dirname "$output")"
{
  printf '%s\n\n' "$summary"
  cat "$tmp/install-rendered.md"
} >"$output"
