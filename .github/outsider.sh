#!/usr/bin/env bash
# Clean-install check: acts as a stranger on a bare machine. Fresh HOME, an empty working directory, a bare PATH, nothing
# from this checkout. Takes the latest published release, downloads its phone app (the APK) and verifies it against the
# sha256 digest the release publishes, builds the `tin` command line from that release's tag (releases publish no
# desktop binary, so Rust is the one install path; it is installed with rustup into the fresh HOME), runs it once and
# runs `tin doctor`. Exit 0 only when every step worked.
# No published release is a failure, not a skip. Optional: GH_TOKEN raises the GitHub API rate limit.
set -euo pipefail

REPO=Egoushka/tin

fail() { echo "OUTSIDER-FAIL: $*" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export HOME="$work/home"
mkdir -p "$HOME" "$work/empty"
cd "$work/empty"
export PATH=/usr/local/bin:/usr/bin:/bin
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME RUSTUP_HOME CARGO_HOME
export CARGO_TARGET_DIR="$work/target"

command -v curl >/dev/null || fail "curl is required on the machine"
command -v git >/dev/null || fail "git is required on the machine"
command -v cc >/dev/null || fail "a C compiler (cc) is required to build tin: the README builds from source and the releases publish no desktop binary"

auth=()
[ -z "${GH_TOKEN:-}" ] || auth=(-H "Authorization: Bearer $GH_TOKEN")

echo "== latest release of $REPO"
code=$(curl -sS -o "$work/latest.json" -w '%{http_code}' ${auth[@]+"${auth[@]}"} \
  -H 'Accept: application/vnd.github+json' "https://api.github.com/repos/$REPO/releases/latest") \
  || fail "could not reach the GitHub API"
case "$code" in
  200) ;;
  404) fail "$REPO has no published release yet; there is nothing to install" ;;
  403 | 429) fail "GitHub API rate limit (HTTP $code); set GH_TOKEN and retry" ;;
  *) fail "GitHub API answered HTTP $code" ;;
esac
tag=$(sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' "$work/latest.json" | head -n 1)
[ -n "$tag" ] || fail "the latest release has no tag_name"
echo "latest: $tag"

echo "== download the phone app of $tag and verify its sha256"
# One field per line, so the parsing does not depend on how the API lays out its JSON.
read -r apk digest url < <(tr ',{}' '\n\n\n' < "$work/latest.json" | awk -F'"' '
  $2 == "name" && $4 ~ /^tin-[^\/]*\.apk$/ { name = $4; digest = "-"; next }
  name != "" && $2 == "digest" && $4 != "" { digest = $4 }
  name != "" && $2 == "browser_download_url" { print name, digest, $4; exit }
') || fail "release $tag carries no tin-*.apk asset: the phone app is not published"
case "$digest" in
  sha256:*) ;;
  *) fail "release $tag publishes no sha256 digest for $apk, so it cannot be verified" ;;
esac
curl -fsSL -o "$work/$apk" "$url" || fail "could not download $apk from $tag"
if command -v sha256sum >/dev/null; then sha=(sha256sum); else sha=(shasum -a 256); fi
actual=$("${sha[@]}" "$work/$apk" | cut -d ' ' -f 1)
[ "$actual" = "${digest#sha256:}" ] || fail "$apk does not match the sha256 that release $tag publishes"
echo "verified: $apk $digest"


echo "== Rust toolchain (the one prerequisite the README names), installed the way rustup.rs says"
curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --no-modify-path >/dev/null \
  || fail "the rustup installer failed"
export PATH="$HOME/.cargo/bin:$PATH"
cargo --version

echo "== build the tin command line from $tag"
cargo install --locked --git "https://github.com/$REPO" --tag "$tag" --root "$work/install" tin-core
export PATH="$work/install/bin:$PATH"
command -v tin >/dev/null || fail "tin is not on PATH after the install"

echo "== version"
version=$(tin --version) || fail "tin --version failed (does $tag predate it? cut a release from a commit that has it)"
echo "$version"
case "$version" in
  "tin "*) ;;
  *) fail "unexpected --version output" ;;
esac

echo "== first run: a policy that allows one read-only system tool, then list it"
cat > policy.toml <<'TOML'
[[allow]]
package = "system"
function = "memory"
TOML
listing=$(tin list --platform macos --policy policy.toml) || fail "tin list failed"
printf '%s\n' "$listing"
printf '%s\n' "$listing" | grep -q 'system__memory' || fail "tin list did not show the allowed tool"

echo "== doctor"
tin doctor --platform macos --policy policy.toml || fail "tin doctor reported a failed check"
echo "outsider: OK"
