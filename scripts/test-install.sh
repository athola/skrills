#!/usr/bin/env bash
# Test suite for install.sh helper functions.
# Exit 0 on success, 1 on any failure.
set -euo pipefail

MYDIR="${0%"${0##*/}"}"
readonly MYDIR="${MYDIR:-./}"
# shellcheck source=scripts/logging.sh
. "${MYDIR%/}/logging.sh"

readonly INSTALL_SCRIPT="${MYDIR%/}/install.sh"

# Colors for output
readonly RED='\033[0;31m'
readonly GREEN='\033[0;32m'
readonly NC='\033[0m' # No Color

PASSED=0
FAILED=0

usage() {
  log "Usage: ${0##*/} [-h] [-x]"
  printf '  %-4s %s\n' \
    "-h" "Show this help and exit" \
    "-x" "Trace execution (set -x)"
  exit 0
}

# Report lines go to stdout with printf: they are the suite's output, and the
# summary count is what callers read.
pass() {
  printf "${GREEN}PASS${NC}: %s\n" "${1}"
  PASSED=$((PASSED + 1))
}

test_fail() {
  printf "${RED}FAIL${NC}: %s\n" "${1}"
  FAILED=$((FAILED + 1))
}

# Route SELECT_ASSET_FROM_JSON through jq or, for "awk", the awk fallback.
use_impl() {
  case "${1}" in
    awk) export SKRILLS_FORCE_NO_JQ=1 ;;
    *) unset SKRILLS_FORCE_NO_JQ ;;
  esac
}

section() {
  printf '\n--- %s ---\n' "${1}"
}

assert_eq() {
  local actual="${1}"
  local expected="${2}"
  local msg="${3}"
  case "${actual}" in
    "${expected}") pass "${msg}" ;;
    *) test_fail "${msg} (expected '${expected}', got '${actual}')" ;;
  esac
}

assert_contains() {
  local haystack="${1}"
  local needle="${2}"
  local msg="${3}"
  case "${haystack}" in
    *"${needle}"*) pass "${msg}" ;;
    *) test_fail "${msg} (expected to contain '${needle}')" ;;
  esac
}

# Source just the helper functions from install.sh
# We extract them to avoid running the main script
extract_functions() {
  # Extract everything between first function and "# --- main"
  sed -n '/^fail()/,/^# --- main/p' "${INSTALL_SCRIPT}" | sed '$d'
}

# Test 1: OS detection
test_group_01() {
  section "OS Detection Tests"
  OS_RESULT=$(OS)
  case "$(uname -s)" in
    Linux) assert_eq "${OS_RESULT}" "linux" "OS detection on Linux" ;;
    Darwin) assert_eq "${OS_RESULT}" "macos" "OS detection on macOS" ;;
    *) test_fail "Unknown OS: $(uname -s)" ;;
  esac
}

# Test 2: ARCH detection
test_group_02() {
  section "ARCH Detection Tests"
  ARCH_RESULT=$(ARCH)
  case "$(uname -m)" in
    x86_64 | amd64) assert_eq "${ARCH_RESULT}" "x86_64" "ARCH detection for x86_64" ;;
    aarch64 | arm64) assert_eq "${ARCH_RESULT}" "aarch64" "ARCH detection for aarch64" ;;
    *) test_fail "Unknown arch: $(uname -m)" ;;
  esac
}

# Test 3: TARGET detection
test_group_03() {
  section "TARGET Detection Tests"
  TARGET_RESULT=$(TARGET)
  assert_contains "${TARGET_RESULT}" "$(ARCH)" "TARGET contains arch"
  case "$(uname -s)" in
    Linux) assert_contains "${TARGET_RESULT}" "linux" "TARGET contains linux" ;;
    Darwin) assert_contains "${TARGET_RESULT}" "darwin" "TARGET contains darwin" ;;
  esac
}

# Test 4: Default values
test_group_04() {
  section "Default Value Tests"
  assert_eq "$(REPO)" "athola/skrills" "Default REPO"
  assert_eq "$(BIN_NAME)" "skrills" "Default BIN_NAME"
}

# Test 5: Environment variable overrides
test_group_05() {
  section "Environment Override Tests"
  OVERRIDE_REPO=$(SKRILLS_GH_REPO=custom/repo REPO)
  assert_eq "${OVERRIDE_REPO}" "custom/repo" "SKRILLS_GH_REPO override"
  OVERRIDE_BIN=$(SKRILLS_BIN_NAME=custom-bin BIN_NAME)
  assert_eq "${OVERRIDE_BIN}" "custom-bin" "SKRILLS_BIN_NAME override"
}

# Test 6: TARGET override
test_group_06() {
  section "TARGET Override Test"
  OVERRIDE_TARGET=$(SKRILLS_TARGET=custom-target TARGET)
  assert_eq "${OVERRIDE_TARGET}" "custom-target" "SKRILLS_TARGET override"
}

# Test 7: API_URL construction
test_group_07() {
  section "API_URL Tests"
  API_LATEST=$(API_URL)
  assert_contains "${API_LATEST}" "releases/latest" "API_URL defaults to latest"
  assert_contains "${API_LATEST}" "athola/skrills" "API_URL contains repo"

  API_VERSIONED=$(SKRILLS_VERSION=1.2.3 API_URL)
  assert_contains "${API_VERSIONED}" "releases/tags/v1.2.3" "API_URL with version"
}

# Test 8: asset selection (SELECT_ASSET_FROM_JSON) — exercises the REAL
# install.sh selection logic, not a copy. Each scenario runs through both the
# jq path and the awk fallback (SKRILLS_FORCE_NO_JQ=1) so neither drifts.
test_group_08() {
  section "Asset Selection: happy path (tarball present)"
  MOCK_RELEASE_JSON='{
    "assets": [
      {
        "name": "skrills-aarch64-apple-darwin.tar.gz",
        "browser_download_url": "https://example.com/darwin-arm64.tar.gz"
      },
      {
        "name": "skrills-x86_64-unknown-linux-gnu.tar.gz",
        "browser_download_url": "https://example.com/linux-x64.tar.gz"
      }
    ]
  }'

  for impl in jq awk; do
    use_impl "${impl}"
    R=$(SELECT_ASSET_FROM_JSON "${MOCK_RELEASE_JSON}" "x86_64-unknown-linux-gnu")
    assert_eq "${R}" "https://example.com/linux-x64.tar.gz" "[${impl}] selects linux tarball URL"
    R=$(SELECT_ASSET_FROM_JSON "${MOCK_RELEASE_JSON}" "aarch64-apple-darwin")
    assert_eq "${R}" "https://example.com/darwin-arm64.tar.gz" "[${impl}] selects darwin tarball URL"
    R=$(SELECT_ASSET_FROM_JSON "${MOCK_RELEASE_JSON}" "nonexistent-target")
    assert_eq "${R}" "" "[${impl}] returns empty for no match"
  done
  unset SKRILLS_FORCE_NO_JQ
}

# Regression: releases ship "skrills-<target>.sha256" beside
# "skrills-<target>.tar.gz", and GitHub lists the .sha256 first because asset
# names sort alphabetically. Both names carry the target triple, so matching
# on the triple alone grabs the 102-byte checksum and tar fails "not in gzip
# format". The ".tar.gz\"" anchor is what tells them apart.
# (commit a6419c2 for jq; the awk fallback fix follows here.)
test_group_09() {
  section "Asset Selection: .sha256 sidecar listed FIRST (negative test)"
  MOCK_SIDECAR_FIRST='{
    "assets": [
      {
        "name": "skrills-x86_64-unknown-linux-gnu.sha256",
        "browser_download_url": "https://example.com/skrills-x86_64-unknown-linux-gnu.sha256"
      },
      {
        "name": "skrills-x86_64-unknown-linux-gnu.tar.gz",
        "browser_download_url": "https://example.com/linux-x64.tar.gz"
      }
    ]
  }'

  for impl in jq awk; do
    use_impl "${impl}"
    R=$(SELECT_ASSET_FROM_JSON "${MOCK_SIDECAR_FIRST}" "x86_64-unknown-linux-gnu")
    assert_eq "${R}" "https://example.com/linux-x64.tar.gz" "[${impl}] skips .sha256 sidecar, picks tarball"
  done
  unset SKRILLS_FORCE_NO_JQ
}

# Edge case: only a checksum is published (tarball upload failed). We must
# return nothing rather than hand a .sha256 URL to tar.
test_group_10() {
  section "Asset Selection: only a .sha256 sidecar exists (edge case)"
  MOCK_ONLY_SIDECAR='{
    "assets": [
      {
        "name": "skrills-x86_64-unknown-linux-gnu.sha256",
        "browser_download_url": "https://example.com/skrills-x86_64-unknown-linux-gnu.sha256"
      }
    ]
  }'
  for impl in jq awk; do
    use_impl "${impl}"
    R=$(SELECT_ASSET_FROM_JSON "${MOCK_ONLY_SIDECAR}" "x86_64-unknown-linux-gnu")
    assert_eq "${R}" "" "[${impl}] returns empty when only a sidecar is published"
  done
  unset SKRILLS_FORCE_NO_JQ
}

# Regression: a draft tag or an API error document has no `.assets` at all.
# jq's `.assets[]` then errors "Cannot iterate over null" and exits 5, and
# `curl | sh` died on that instead of printing the actionable
# "no release asset found" message the installer has for this case.
test_group_11() {
  section "Asset Selection: release document with no assets array"
  MOCK_NO_ASSETS='{ "tag_name": "v9.9.9", "message": "Not Found" }'
  for impl in jq awk; do
    use_impl "${impl}"
    NO_ASSETS_RC=0
    R="$(SELECT_ASSET_FROM_JSON "${MOCK_NO_ASSETS}" "x86_64-unknown-linux-gnu" 2>/dev/null)" ||
      NO_ASSETS_RC=${?}
    assert_eq "${NO_ASSETS_RC}" "0" "[${impl}] exits 0 when the document has no assets array"
    assert_eq "${R}" "" "[${impl}] returns empty when the document has no assets array"
  done
  unset SKRILLS_FORCE_NO_JQ
}

# Regression: api.github.com pretty-prints today, but a minifying proxy or a
# GitHub Enterprise host can return the whole document on one line. The awk
# fallback's greedy gsub then kept the LAST url in the document, so a Linux
# host was handed the macOS build. Every other fixture here is multi-line, so
# the suite could not see it.
test_group_12() {
  section "Asset Selection: minified single-line JSON"
  MOCK_MINIFIED='{"assets":[{"name":"skrills-x86_64-unknown-linux-gnu.tar.gz","browser_download_url":"https://example.com/linux-x64.tar.gz"},{"name":"skrills-aarch64-apple-darwin.tar.gz","browser_download_url":"https://example.com/darwin-arm64.tar.gz"}]}'
  for impl in jq awk; do
    use_impl "${impl}"
    R=$(SELECT_ASSET_FROM_JSON "${MOCK_MINIFIED}" "x86_64-unknown-linux-gnu")
    assert_eq "${R}" "https://example.com/linux-x64.tar.gz" \
      "[${impl}] picks the linux tarball from minified JSON"
    R=$(SELECT_ASSET_FROM_JSON "${MOCK_MINIFIED}" "aarch64-apple-darwin")
    assert_eq "${R}" "https://example.com/darwin-arm64.tar.gz" \
      "[${impl}] picks the darwin tarball from minified JSON"
  done
  unset SKRILLS_FORCE_NO_JQ
}

# Regression: `first(...)` instead of `| head -n1`. head closes the pipe as
# soon as it has a line, jq dies of SIGPIPE, and `set -o pipefail` turns that
# into exit 141 for the whole installer. The fixtures above are far too small
# to fill a pipe buffer, so only a large document exercises it.
test_group_13() {
  section "Asset Selection: thousands of matching assets under pipefail"
  build_many_assets() {
    local count="${1}" i
    printf '{\n  "assets": [\n'
    for ((i = 1; i <= count; i++)); do
      if ((i > 1)); then printf ',\n'; fi
      printf '    { "name": "skrills-x86_64-unknown-linux-gnu.tar.gz",'
      printf ' "browser_download_url": "https://example.com/%05d.tar.gz" }' "${i}"
    done
    printf '\n  ]\n}\n'
  }
  MOCK_MANY_ASSETS="$(build_many_assets 3000)"
  for impl in jq awk; do
    use_impl "${impl}"
    MANY_RC=0
    R="$(SELECT_ASSET_FROM_JSON "${MOCK_MANY_ASSETS}" "x86_64-unknown-linux-gnu")" || MANY_RC=${?}
    assert_eq "${MANY_RC}" "0" "[${impl}] exits 0 with 3000 matching assets"
    assert_eq "${R}" "https://example.com/00001.tar.gz" "[${impl}] returns the first matching asset"
  done
  unset SKRILLS_FORCE_NO_JQ
}

# Checksum verification. Releases ship "skrills-<target>.sha256" holding one
# sha256sum line, "<64 hex>  skrills-<target>.tar.gz". Served over file:// so
# the suite stays offline.
test_group_14() {
  section "Checksum verification (VERIFY_CHECKSUM)"
  CK_DIR="$(mktemp -d)"
  printf 'payload\n' >"${CK_DIR}/pkg.tar.gz"
  CK_GOOD="d4e4877bac978b7952f0d544fc52ebff5411d351d129f1f056fa43f11da9af2b"
  CK_BAD="0000000000000000000000000000000000000000000000000000000000000000"
  printf '%s  skrills-x86_64-unknown-linux-gnu.tar.gz\n' "${CK_GOOD}" >"${CK_DIR}/good.sha256"
  printf '%s  skrills-x86_64-unknown-linux-gnu.tar.gz\n' "${CK_BAD}" >"${CK_DIR}/bad.sha256"
  printf '<html>404: Not Found</html>\n' >"${CK_DIR}/html.sha256"

  # VERIFY_CHECKSUM reports through fail(), which exits. Run it in a subshell so
  # a negative case cannot take the rest of the suite down with it.
  run_verify() {
    VERIFY_RC=0
    VERIFY_OUT="$( (VERIFY_CHECKSUM "${1}" "${2}") 2>&1)" || VERIFY_RC=${?}
  }

  run_verify "${CK_DIR}/pkg.tar.gz" "file://${CK_DIR}/good.sha256"
  assert_eq "${VERIFY_RC}" "0" "a matching sidecar verifies"
  assert_contains "${VERIFY_OUT}" "${CK_GOOD}" "a matching sidecar reports the digest"

  run_verify "${CK_DIR}/pkg.tar.gz" "file://${CK_DIR}/bad.sha256"
  assert_eq "${VERIFY_RC}" "1" "a mismatched sidecar fails"
  assert_contains "${VERIFY_OUT}" "checksum mismatch" "a mismatch names the failure"

  run_verify "${CK_DIR}/pkg.tar.gz" "file://${CK_DIR}/absent.sha256"
  assert_eq "${VERIFY_RC}" "1" "a missing sidecar fails"
  assert_contains "${VERIFY_OUT}" "SKRILLS_SKIP_CHECKSUM" "a missing sidecar names the opt-out"

  run_verify "${CK_DIR}/pkg.tar.gz" "file://${CK_DIR}/html.sha256"
  assert_eq "${VERIFY_RC}" "1" "a sidecar that is not a digest line fails"
  assert_contains "${VERIFY_OUT}" "not a sha256 digest" "a non-digest sidecar names the reason"

  export SKRILLS_SKIP_CHECKSUM=1
  run_verify "${CK_DIR}/pkg.tar.gz" "file://${CK_DIR}/absent.sha256"
  assert_eq "${VERIFY_RC}" "0" "SKRILLS_SKIP_CHECKSUM=1 installs without a sidecar"
  unset SKRILLS_SKIP_CHECKSUM

  export SKRILLS_FORCE_SHASUM=1
  run_verify "${CK_DIR}/pkg.tar.gz" "file://${CK_DIR}/good.sha256"
  assert_eq "${VERIFY_RC}" "0" "[shasum] shasum -a 256 produces the same digest as sha256sum"

  # A digest tool that produces nothing must not read as a match against an
  # empty expected value.
  STUB_BIN="${CK_DIR}/stub-bin"
  mkdir -p "${STUB_BIN}"
  printf '#!/bin/sh\nexit 1\n' >"${STUB_BIN}/shasum"
  chmod +x "${STUB_BIN}/shasum"
  VERIFY_RC=0
  VERIFY_OUT="$( (PATH="${STUB_BIN}:${PATH}" VERIFY_CHECKSUM "${CK_DIR}/pkg.tar.gz" \
    "file://${CK_DIR}/good.sha256") 2>&1)" || VERIFY_RC=${?}
  assert_eq "${VERIFY_RC}" "1" "a digest tool that produces nothing fails"
  assert_contains "${VERIFY_OUT}" "unable to compute" "a failed digest names the reason"
  unset SKRILLS_FORCE_SHASUM
}

# End to end through DOWNLOAD_AND_EXTRACT: the check must run before tar, so a
# tampered tarball never puts a binary in the install directory. The sidecar
# URL is derived from the tarball URL, so both live side by side as a release
# publishes them.
test_group_15() {
  section "DOWNLOAD_AND_EXTRACT verifies before installing"
  REL_DIR="${CK_DIR}/release"
  mkdir -p "${REL_DIR}/stage"
  printf '#!/bin/sh\necho fake skrills\n' >"${REL_DIR}/stage/skrills"
  tar -czf "${REL_DIR}/skrills-x86_64-unknown-linux-gnu.tar.gz" -C "${REL_DIR}/stage" skrills
  REL_TARBALL_URL="file://${REL_DIR}/skrills-x86_64-unknown-linux-gnu.tar.gz"
  REL_SUM="$(SHA256_OF "${REL_DIR}/skrills-x86_64-unknown-linux-gnu.tar.gz")"

  # DOWNLOAD_AND_EXTRACT installs its own EXIT trap and exits through fail(), so
  # every run happens in a subshell.
  run_install() {
    INSTALL_RC=0
    INSTALL_OUT="$( (DOWNLOAD_AND_EXTRACT "${REL_TARBALL_URL}" "${1}" skrills) 2>&1)" ||
      INSTALL_RC=${?}
  }

  printf '%s  skrills-x86_64-unknown-linux-gnu.tar.gz\n' "${CK_BAD}" \
    >"${REL_DIR}/skrills-x86_64-unknown-linux-gnu.sha256"
  run_install "${CK_DIR}/bin-tampered"
  assert_eq "${INSTALL_RC}" "1" "a tarball that fails its checksum is not installed"
  assert_contains "${INSTALL_OUT}" "checksum mismatch" "the refusal names the mismatch"
  if [ -e "${CK_DIR}/bin-tampered/skrills" ]; then
    test_fail "a tarball that fails its checksum left a binary behind"
  else
    pass "a tarball that fails its checksum leaves no binary behind"
  fi

  rm -f "${REL_DIR}/skrills-x86_64-unknown-linux-gnu.sha256"
  run_install "${CK_DIR}/bin-nosidecar"
  assert_eq "${INSTALL_RC}" "1" "a release without a sidecar is not installed"
  if [ -e "${CK_DIR}/bin-nosidecar/skrills" ]; then
    test_fail "a release without a sidecar left a binary behind"
  else
    pass "a release without a sidecar leaves no binary behind"
  fi

  printf '%s  skrills-x86_64-unknown-linux-gnu.tar.gz\n' "${REL_SUM}" \
    >"${REL_DIR}/skrills-x86_64-unknown-linux-gnu.sha256"
  run_install "${CK_DIR}/bin-good"
  assert_eq "${INSTALL_RC}" "0" "a tarball matching its sidecar installs"
  if [ -x "${CK_DIR}/bin-good/skrills" ]; then
    pass "a verified tarball installs an executable binary"
  else
    test_fail "a verified tarball did not install an executable binary (${INSTALL_OUT})"
  fi
}

# install_hook_and_mcp runs `skrills setup --yes`. Setup refuses --yes without
# --client, so the installer must always name one. A stub binary records each
# invocation and rejects a call without --client the way the real one does.
test_group_16() {
  section "install_hook_and_mcp names a client for setup"
  SETUP_DIR="${CK_DIR}/setup"
  mkdir -p "${SETUP_DIR}/bin"
  cat >"${SETUP_DIR}/bin/skrills" <<'STUB'
#!/bin/sh
echo "$*" >>"$SETUP_LOG"
case " $* " in
  *" --client ${SETUP_FAILS:-none} "*) exit 3 ;;
  *" --client "*) exit 0 ;;
  *) echo "Error: --client required in non-interactive mode (--yes)" >&2; exit 1 ;;
esac
STUB
  chmod +x "${SETUP_DIR}/bin/skrills"

  # Runs install_hook_and_mcp against a fresh HOME holding the given client
  # directories. Extra environment goes in front, e.g. `SKRILLS_CLIENT=all`.
  run_setup() {
    local home="${SETUP_DIR}/home-${1}"
    shift
    rm -rf "${home}"
    mkdir -p "${home}"
    local d
    for d in "$@"; do mkdir -p "${home}/${d}"; done
    export SETUP_LOG="${home}/setup.log"
    : >"${SETUP_LOG}"
    SETUP_RC=0
    SETUP_OUT="$( (HOME="${home}" bin_dir="${SETUP_DIR}/bin" bin_name=skrills \
      install_hook_and_mcp) 2>&1)" || SETUP_RC=${?}
    SETUP_CALLS="$(cat "${SETUP_LOG}")"
  }

  # Like assert_eq, but a failure also shows what setup printed, so a CI log
  # carries the reason and not only the mismatch.
  assert_setup_eq() {
    case "${1}" in
      "${2}") pass "${3}" ;;
      *) test_fail "${3} (expected '${2}', got '${1}'); setup output: ${SETUP_OUT}" ;;
    esac
  }

  unset SKRILLS_CLIENT SKRILLS_UNIVERSAL SKRILLS_NO_HOOK
  run_setup none
  assert_setup_eq "${SETUP_RC}" "0" "setup succeeds when no client directory exists"
  assert_setup_eq "${SETUP_CALLS}" "setup --yes --client claude --bin-dir ${SETUP_DIR}/bin" \
    "with no client directory, setup targets Claude Code in the install dir"

  run_setup two .codex .cursor
  assert_setup_eq "${SETUP_RC}" "0" "setup succeeds for two detected clients"
  assert_setup_eq "${SETUP_CALLS}" "setup --yes --client codex --bin-dir ${SETUP_DIR}/bin
setup --yes --client cursor --bin-dir ${SETUP_DIR}/bin" \
    "each detected client directory gets its own setup run"

  export SETUP_FAILS=codex
  run_setup failing .codex .cursor
  unset SETUP_FAILS
  assert_setup_eq "${SETUP_RC}" "1" "a client whose setup fails fails the install"
  assert_setup_eq "${SETUP_CALLS}" "setup --yes --client codex --bin-dir ${SETUP_DIR}/bin
setup --yes --client cursor --bin-dir ${SETUP_DIR}/bin" \
    "a failed setup does not stop the next client"
  case "${SETUP_OUT}" in
    *"setup failed for: codex"*) pass "the failed client is named" ;;
    *) test_fail "the failed client is named; setup output: ${SETUP_OUT}" ;;
  esac

  SKRILLS_CLIENT=all run_setup override .codex
  assert_setup_eq "${SETUP_CALLS}" "setup --yes --client all --bin-dir ${SETUP_DIR}/bin" \
    "SKRILLS_CLIENT overrides detection"

  SKRILLS_UNIVERSAL=1 run_setup universal .claude
  assert_setup_eq "${SETUP_CALLS}" "setup --yes --client claude --bin-dir ${SETUP_DIR}/bin --universal" \
    "SKRILLS_UNIVERSAL=1 passes --universal"
}

main() {
  case "${1:-}" in
    *[uU][sS][aA][gG][eE] | *[hH][eE][lL][pP]) usage ;;
  esac
  local opt
  while getopts ":hx" opt; do
    case "${opt}" in
      h) usage ;;
      x) set -x ;;
      *)
        log 3 "Unknown flag: -${OPTARG}"
        exit 64
        ;;
    esac
  done

  # Create a temp file with the functions
  FUNC_FILE=$(mktemp)
  trap 'rm -f "${FUNC_FILE}"; rm -rf "${CK_DIR:-}"' EXIT
  extract_functions >"${FUNC_FILE}"
  # shellcheck source=/dev/null # generated from install.sh above
  source "${FUNC_FILE}"

  printf '%s\n' "=== Testing install.sh helper functions ==="
  test_group_01
  test_group_02
  test_group_03
  test_group_04
  test_group_05
  test_group_06
  test_group_07
  test_group_08
  test_group_09
  test_group_10
  test_group_11
  test_group_12
  test_group_13
  test_group_14
  test_group_15
  test_group_16

  printf '\n'
  banner "Results: ${PASSED} passed, ${FAILED} failed"

  case "${FAILED}" in
    0) exit 0 ;;
    *) exit 1 ;;
  esac
}

main "$@"
