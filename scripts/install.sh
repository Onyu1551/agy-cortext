#!/usr/bin/env bash
# Install or upgrade agy-cortext (and optionally engram) on Linux x86_64 and macOS arm64.
# Supports prebuilt GitHub Releases (with SHA-256 verification and safe tar extraction)
# as well as building from a local repository checkout via --from-source.

set -euo pipefail

USER_AGENT="agy-cortext-installer/0.1.0"
FROM_SOURCE=0
SKIP_ENGRAM=0
VERSION="latest"
REPO="Onyu1551/agy-cortext"
BIN_DIR="${HOME}/.local/bin"
TMP_DIR=""
AGY_TARGET=""
ENGRAM_SUFFIX=""

info() {
  printf '[agy-cortext] %s\n' "$*"
}

warn() {
  printf '[agy-cortext] WARNING: %s\n' "$*" >&2
}

die() {
  printf '[agy-cortext] ERROR: %s\n' "$*" >&2
  exit 1
}

cleanup() {
  if [[ -n "${TMP_DIR:-}" && -d "$TMP_DIR" ]]; then
    rm -rf "$TMP_DIR"
  fi
}

usage() {
  cat <<'EOF'
Usage: install.sh [OPTIONS]

Install or upgrade agy-cortext (and optionally engram) on Linux / macOS.

Options:
  --from-source          Build and install from a local agy-cortext checkout
  --skip-engram          Skip downloading/installing engram
  --version <tag|latest> Release tag to install (default: latest)
  --repo <owner/repo>    GitHub repository slug (default: Onyu1551/agy-cortext)
  --bin-dir <dir>        Binary install directory (default: ~/.local/bin)
  -h, --help             Show this help message

Environment:
  GITHUB_TOKEN           Optional GitHub token for authenticated GitHub API requests
  XDG_DATA_HOME          Base dir for persistent plugin bundle when `agy` CLI is absent
EOF
}

parse_args() {
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --from-source)
        FROM_SOURCE=1
        shift
        ;;
      --skip-engram)
        SKIP_ENGRAM=1
        shift
        ;;
      --version)
        [[ $# -ge 2 ]] || die "--version requires a value"
        VERSION="$2"
        shift 2
        ;;
      --version=*)
        VERSION="${1#*=}"
        shift
        ;;
      --repo)
        [[ $# -ge 2 ]] || die "--repo requires a value"
        REPO="$2"
        shift 2
        ;;
      --repo=*)
        REPO="${1#*=}"
        shift
        ;;
      --bin-dir)
        [[ $# -ge 2 ]] || die "--bin-dir requires a value"
        BIN_DIR="$2"
        shift 2
        ;;
      --bin-dir=*)
        BIN_DIR="${1#*=}"
        shift
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        die "Unknown option: $1 (run with --help for usage)"
        ;;
    esac
  done
  [[ -n "$BIN_DIR" ]] || die "--bin-dir cannot be empty"
}

validate_repo_slug() {
  local slug="$1"
  local owner repo
  if [[ ! "$slug" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]]; then
    die "Invalid repository slug '$slug' (expected owner/repo)"
  fi
  owner="${slug%%/*}"
  repo="${slug#*/}"
  if [[ "$owner" == "." || "$owner" == ".." || "$owner" == *".."* || "$repo" == "." || "$repo" == ".." || "$repo" == *".."* ]]; then
    die "Invalid repository slug '$slug'"
  fi
}

validate_version_tag() {
  local tag="$1"
  if [[ -z "$tag" || "$tag" == "latest" ]]; then
    return 0
  fi
  if [[ ! "$tag" =~ ^[A-Za-z0-9._+-]+$ || "$tag" == *".."* ]]; then
    die "Invalid release version tag '$tag'"
  fi
}

resolve_target() {
  local os="$1"
  local arch="$2"
  local from_source="${3:-0}"
  AGY_TARGET=""
  ENGRAM_SUFFIX=""

  case "${os}/${arch}" in
    Linux/x86_64)
      AGY_TARGET="linux-x86_64"
      ENGRAM_SUFFIX="linux_amd64.tar.gz"
      ;;
    Darwin/arm64)
      AGY_TARGET="darwin-arm64"
      ENGRAM_SUFFIX="darwin_arm64.tar.gz"
      ;;
    Linux/aarch64|Linux/arm64)
      ENGRAM_SUFFIX="linux_arm64.tar.gz"
      if [[ "$from_source" -ne 1 ]]; then
        die "Prebuilt release targets Linux/x86_64 and Darwin/arm64; detected ${os}/${arch}. Re-run with --from-source."
      fi
      ;;
    Darwin/x86_64)
      ENGRAM_SUFFIX="darwin_amd64.tar.gz"
      if [[ "$from_source" -ne 1 ]]; then
        die "Prebuilt release targets Linux/x86_64 and Darwin/arm64; detected ${os}/${arch}. Re-run with --from-source."
      fi
      ;;
    *)
      if [[ "$from_source" -ne 1 ]]; then
        die "Prebuilt release targets Linux/x86_64 and Darwin/arm64; detected ${os}/${arch}. Re-run with --from-source."
      fi
      ;;
  esac
}

require_cmd() {
  command -v "$1" >/dev/null 2>&1 || die "Required command '$1' not found on PATH"
}

fetch_release_json() {
  local repo="$1"
  local tag="$2"
  local endpoint
  local -a curl_args

  require_cmd curl
  if [[ -z "$tag" || "$tag" == "latest" ]]; then
    endpoint="https://api.github.com/repos/${repo}/releases/latest"
  else
    endpoint="https://api.github.com/repos/${repo}/releases/tags/${tag}"
  fi

  curl_args=(
    --proto '=https'
    --tlsv1.2
    -fsSL
    -H "User-Agent: ${USER_AGENT}"
    -H "Accept: application/vnd.github+json"
  )
  if [[ -n "${GITHUB_TOKEN:-}" ]]; then
    curl_args+=(-H "Authorization: Bearer ${GITHUB_TOKEN}")
  fi

  curl "${curl_args[@]}" "$endpoint"
}

find_release_asset() {
  local release_json="$1"
  local suffix_or_name="$2"
  local result=""
  local name="" url=""

  if command -v python3 >/dev/null 2>&1 && python3 --version >/dev/null 2>&1; then
    result="$(printf '%s' "$release_json" | python3 -c '
import json, sys
needle = sys.argv[1].lower()
data = json.load(sys.stdin)
for asset in data.get("assets", []):
    name = str(asset.get("name", ""))
    low = name.lower()
    if low == needle or low.endswith(needle):
        url = str(asset.get("browser_download_url", ""))
        print(name, url)
        sys.exit(0)
sys.exit(1)
' "$suffix_or_name")" || die "Release asset matching '${suffix_or_name}' not found"
  elif command -v jq >/dev/null 2>&1; then
    result="$(printf '%s' "$release_json" | jq -er --arg m "$(printf '%s' "$suffix_or_name" | tr '[:upper:]' '[:lower:]')" '
      (.assets // [])
      | map(select((.name | ascii_downcase) == $m or ((.name | ascii_downcase) | endswith($m))))
      | .[0]
      | "\(.name) \(.browser_download_url)"
    ')" || die "Release asset matching '${suffix_or_name}' not found"
  elif command -v node >/dev/null 2>&1; then
    result="$(printf '%s' "$release_json" | node -e '
const fs = require("fs");
const needle = process.argv[1].toLowerCase();
const data = JSON.parse(fs.readFileSync(0, "utf8"));
const hit = (data.assets || []).find((a) => {
  const low = String(a.name || "").toLowerCase();
  return low === needle || low.endsWith(needle);
});
if (!hit) process.exit(1);
console.log(`${hit.name} ${hit.browser_download_url}`);
' "$suffix_or_name")" || die "Release asset matching '${suffix_or_name}' not found"
  elif command -v python >/dev/null 2>&1 && python --version >/dev/null 2>&1; then
    result="$(printf '%s' "$release_json" | python -c '
import json, sys
needle = sys.argv[1].lower()
data = json.load(sys.stdin)
for asset in data.get("assets", []):
    name = str(asset.get("name", ""))
    low = name.lower()
    if low == needle or low.endswith(needle):
        url = str(asset.get("browser_download_url", ""))
        print(name, url)
        sys.exit(0)
sys.exit(1)
' "$suffix_or_name")" || die "Release asset matching '${suffix_or_name}' not found"
  else
    die "One of python3, jq, or node is required to parse GitHub Releases JSON"
  fi

  read -r name url <<< "$result"
  if [[ -z "$name" || -z "$url" ]]; then
    die "Release asset matching '${suffix_or_name}' returned empty metadata"
  fi
  if [[ "$url" != https://* ]]; then
    die "Refusing non-HTTPS download URL for '${name}': ${url}"
  fi
  printf '%s %s\n' "$name" "$url"
}

download_file() {
  local url="$1"
  local out_file="$2"
  require_cmd curl
  if [[ "$url" != https://* ]]; then
    die "Refusing non-HTTPS download URL: ${url}"
  fi
  curl --proto '=https' --tlsv1.2 -fsSL \
    -H "User-Agent: ${USER_AGENT}" \
    -o "$out_file" \
    "$url"
}

compute_sha256() {
  local file_path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file_path" | awk '{print tolower($1)}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$file_path" | awk '{print tolower($1)}'
  else
    die "Neither sha256sum nor shasum found; cannot verify SHA-256 checksums"
  fi
}

assert_sha256_match() {
  local file_path="$1"
  local checksums_file="$2"
  local asset_name="$3"
  local expected actual

  expected="$(awk -v target="$(printf '%s' "$asset_name" | tr '[:upper:]' '[:lower:]')" '
    NF >= 2 {
      fname = $2
      sub(/^\*/, "", fname)
      sub(/^\.\//, "", fname)
      if (tolower(fname) == target) {
        print tolower($1)
        exit
      }
    }
  ' "$checksums_file")"

  if [[ -z "$expected" ]]; then
    die "Checksum entry for '${asset_name}' not found in ${checksums_file}"
  fi
  if [[ ! "$expected" =~ ^[0-9a-f]{64}$ ]]; then
    die "Malformed SHA-256 checksum for '${asset_name}': ${expected}"
  fi

  actual="$(compute_sha256 "$file_path")"
  if [[ "$actual" != "$expected" ]]; then
    die "SHA-256 mismatch for ${asset_name}: expected ${expected}, got ${actual}"
  fi
  info "Verified SHA-256 for ${asset_name}"
}

extract_tar_gz_safe() {
  local archive="$1"
  local dest_dir="$2"
  local entry_count=0
  local list_out verbose_out entry line first_char

  require_cmd tar

  list_out="$(tar -tzf "$archive")" || die "Failed to list tar archive: ${archive}"
  while IFS= read -r entry; do
    [[ -n "$entry" ]] || continue
    entry_count=$((entry_count + 1))
    if [[ "$entry" == /* || "$entry" == *'\'* || "$entry" == *:* ]]; then
      die "Refusing unsafe archive entry path: ${entry}"
    fi
    if [[ "$entry" == ".." || "$entry" == ../* || "$entry" == */.. || "$entry" == */../* ]]; then
      die "Refusing path-traversal archive entry: ${entry}"
    fi
  done <<< "$list_out"

  if [[ "$entry_count" -eq 0 ]]; then
    die "Refusing empty archive: ${archive}"
  fi

  verbose_out="$(tar -tvzf "$archive")" || die "Failed to inspect tar archive: ${archive}"
  while IFS= read -r line; do
    [[ -n "$line" ]] || continue
    first_char="${line:0:1}"
    if [[ "$first_char" != "-" && "$first_char" != "d" ]]; then
      die "Refusing non-regular archive entry (type '${first_char}'): ${line}"
    fi
    if [[ "$line" == *" -> "* || "$line" == *" link to "* ]]; then
      die "Refusing link archive entry: ${line}"
    fi
  done <<< "$verbose_out"

  rm -rf "$dest_dir"
  mkdir -p "$dest_dir"
  tar -xzf "$archive" -C "$dest_dir"
}

install_binary_atomic() {
  local src="$1"
  local dest="$2"
  local dest_dir dest_base tmp_dest

  if [[ ! -f "$src" || -L "$src" ]]; then
    die "Source binary is missing or is a symlink: ${src}"
  fi

  dest_dir="$(dirname "$dest")"
  dest_base="$(basename "$dest")"
  mkdir -p "$dest_dir"
  tmp_dest="${dest_dir}/.${dest_base}.tmp.$$"

  install -m 0755 "$src" "$tmp_dest"
  if ! mv -f "$tmp_dest" "$dest"; then
    rm -f "$tmp_dest"
    die "Failed to move ${tmp_dest} into ${dest}"
  fi
}

persist_plugin_bundle() {
  local src_plugin_dir="$1"
  local data_home target_dir tmp_target

  data_home="${XDG_DATA_HOME:-${HOME}/.local/share}"
  target_dir="${data_home}/agy-cortext/plugin"
  mkdir -p "$(dirname "$target_dir")"
  tmp_target="${target_dir}.tmp.$$"
  rm -rf "$tmp_target"
  cp -R "$src_plugin_dir" "$tmp_target"
  rm -rf "$target_dir"
  mv "$tmp_target" "$target_dir"
  printf '%s\n' "$target_dir"
}

resolve_repo_root() {
  local script_dir candidate
  if [[ -n "${BASH_SOURCE[0]:-}" && -f "${BASH_SOURCE[0]}" ]]; then
    script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
    candidate="$(cd "${script_dir}/.." && pwd)"
    if [[ -f "${candidate}/Cargo.toml" && -f "${candidate}/plugin.json" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  fi
  if [[ -f "${PWD}/Cargo.toml" && -f "${PWD}/plugin.json" ]]; then
    printf '%s\n' "$PWD"
    return 0
  fi
  die "--from-source requires running inside an agy-cortext repository checkout"
}

main() {
  parse_args "$@"
  validate_repo_slug "$REPO"
  validate_version_tag "$VERSION"
  resolve_target "$(uname -s)" "$(uname -m)" "$FROM_SOURCE"

  mkdir -p "$BIN_DIR"
  TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/agy-cortext-install.XXXXXX")"
  trap cleanup EXIT

  # 1. Install engram unless --skip-engram is set.
  if [[ "$SKIP_ENGRAM" -ne 1 ]]; then
    if [[ -z "$ENGRAM_SUFFIX" ]]; then
      die "No prebuilt engram archive mapping for $(uname -s)/$(uname -m). Install engram separately and re-run with --skip-engram."
    fi
    info "Fetching latest Gentleman-Programming/engram release..."
    local engram_json engram_asset engram_sums engram_name engram_url sums_name sums_url engram_bin
    engram_json="$(fetch_release_json "Gentleman-Programming/engram" "latest")"
    engram_asset="$(find_release_asset "$engram_json" "$ENGRAM_SUFFIX")"
    engram_sums="$(find_release_asset "$engram_json" "checksums.txt")"
    read -r engram_name engram_url <<< "$engram_asset"
    read -r sums_name sums_url <<< "$engram_sums"

    download_file "$engram_url" "${TMP_DIR}/${engram_name}"
    download_file "$sums_url" "${TMP_DIR}/${sums_name}"
    assert_sha256_match "${TMP_DIR}/${engram_name}" "${TMP_DIR}/${sums_name}" "$engram_name"

    extract_tar_gz_safe "${TMP_DIR}/${engram_name}" "${TMP_DIR}/engram"
    engram_bin=""
    local cand
    while IFS= read -r cand; do
      engram_bin="$cand"
      break
    done < <(find "${TMP_DIR}/engram" -type f -name engram)
    if [[ -z "$engram_bin" || ! -f "$engram_bin" || -L "$engram_bin" ]]; then
      die "engram binary not found inside ${engram_name}"
    fi
    install_binary_atomic "$engram_bin" "${BIN_DIR}/engram"
    info "Installed engram to ${BIN_DIR}/engram"
  fi

  # 2. Install agy-cortext binary and locate plugin directory.
  local plugin_dir=""
  if [[ "$FROM_SOURCE" -eq 1 ]]; then
    local repo_root release_bin
    repo_root="$(resolve_repo_root)"
    release_bin="${repo_root}/target/release/agy-cortext"
    if [[ ! -f "$release_bin" ]]; then
      info "Building UI and release binary from source in ${repo_root}..."
      require_cmd npm
      require_cmd cargo
      (
        cd "$repo_root"
        npm --prefix ui ci
        npm --prefix ui run build
        cargo build --release -p agy-cortext-cli
      )
    fi
    install_binary_atomic "$release_bin" "${BIN_DIR}/agy-cortext"
    plugin_dir="$repo_root"
    info "Installed local agy-cortext to ${BIN_DIR}/agy-cortext"
  else
    info "Fetching ${REPO} release (${VERSION})..."
    local agy_json agy_asset agy_sums agy_name agy_url agy_sums_name agy_sums_url agy_bin
    agy_json="$(fetch_release_json "$REPO" "$VERSION")"
    agy_asset="$(find_release_asset "$agy_json" "agy-cortext-${AGY_TARGET}.tar.gz")"
    agy_sums="$(find_release_asset "$agy_json" "SHA256SUMS.txt")"
    read -r agy_name agy_url <<< "$agy_asset"
    read -r agy_sums_name agy_sums_url <<< "$agy_sums"

    download_file "$agy_url" "${TMP_DIR}/${agy_name}"
    download_file "$agy_sums_url" "${TMP_DIR}/${agy_sums_name}"
    assert_sha256_match "${TMP_DIR}/${agy_name}" "${TMP_DIR}/${agy_sums_name}" "$agy_name"

    extract_tar_gz_safe "${TMP_DIR}/${agy_name}" "${TMP_DIR}/agy-cortext"
    agy_bin="${TMP_DIR}/agy-cortext/bin/agy-cortext"
    if [[ ! -f "$agy_bin" || -L "$agy_bin" ]]; then
      die "bin/agy-cortext not found inside ${agy_name}"
    fi
    install_binary_atomic "$agy_bin" "${BIN_DIR}/agy-cortext"
    plugin_dir="${TMP_DIR}/agy-cortext/plugin"
    info "Installed agy-cortext to ${BIN_DIR}/agy-cortext"
  fi

  # 3. Ensure BIN_DIR is on PATH for immediate verification and plugin checks.
  local path_already_configured=0
  case ":${PATH}:" in
    *":${BIN_DIR}:"*) path_already_configured=1 ;;
  esac
  export PATH="${BIN_DIR}:${PATH}"

  # 4. Validate and install plugin via Antigravity CLI if available.
  if command -v agy >/dev/null 2>&1; then
    info "Validating plugin manifest (${plugin_dir})..."
    agy plugin validate --strict "$plugin_dir"
    info "Installing agy-cortext plugin into Antigravity..."
    agy plugin install "$plugin_dir"
  else
    local manual_plugin_dir="$plugin_dir"
    if [[ "$FROM_SOURCE" -ne 1 ]]; then
      manual_plugin_dir="$(persist_plugin_bundle "$plugin_dir")"
      info "Copied plugin bundle to persistent directory: ${manual_plugin_dir}"
    fi
    warn "'agy' CLI not found on PATH. Run manually after adding 'agy' to PATH:"
    warn "  agy plugin validate --strict \"${manual_plugin_dir}\""
    warn "  agy plugin install \"${manual_plugin_dir}\""
  fi

  # 5. Summary verification.
  info "Verification:"
  "${BIN_DIR}/agy-cortext" --version
  if [[ "$SKIP_ENGRAM" -ne 1 && -x "${BIN_DIR}/engram" ]]; then
    "${BIN_DIR}/engram" version
  fi
  if command -v agy >/dev/null 2>&1; then
    agy plugin list
  fi

  if [[ "$path_already_configured" -ne 1 ]]; then
    warn "${BIN_DIR} is not currently in your PATH. Add it to your shell profile:"
    warn "  export PATH=\"${BIN_DIR}:\$PATH\""
  fi
  info "Installation complete."
}

if [[ -z "${AGY_CORTEXT_INSTALL_SOURCE_ONLY:-}" ]]; then
  main "$@"
fi
