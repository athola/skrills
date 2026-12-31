#!/usr/bin/env bash
# entrypoint.sh: run skrills validate and emit GitHub annotations.
# Expected env vars (set by action.yml):
#   INPUT_TARGETS: comma-separated targets (claude, codex, copilot, all, both)
#   INPUT_STRICT: "true" to fail on errors, "false" for annotations only
#   INPUT_PATH: skills directory path
#
# A pull request writes the skills being validated, so nothing read from them
# may reach the log unescaped: the runner obeys any line that starts with `::`.
set -euo pipefail

strict="${INPUT_STRICT:-true}"
skill_path="${INPUT_PATH:-skills/}"
tmp_dir="${RUNNER_TEMP:-/tmp}"
json_out="${tmp_dir}/skrills-validate.json"

# ---- sanity checks ---------------------------------------------------------
if ! command -v skrills >/dev/null 2>&1; then
  echo "::error::skrills binary not found on PATH. Check the install step."
  exit 1
fi

# GitHub-hosted runners include jq; self-hosted may not.
if ! command -v jq >/dev/null 2>&1; then
  echo "::error::jq is required to parse validation output but was not found."
  exit 1
fi

# ---- targets ----------------------------------------------------------------
# `skrills validate` takes one target, so a list becomes one run per CLI.
# `both` and `all` are spelled out first, so no CLI is checked twice.
wants_claude=0
wants_codex=0
wants_copilot=0
requested_targets="${INPUT_TARGETS:-all}"
IFS=', ' read -r -a requested <<<"${requested_targets//$'\n'/,}"
for target in "${requested[@]}"; do
  case "$target" in
    "") ;;
    claude) wants_claude=1 ;;
    codex) wants_codex=1 ;;
    copilot) wants_copilot=1 ;;
    both) wants_claude=1 wants_codex=1 ;;
    all) wants_claude=1 wants_codex=1 wants_copilot=1 ;;
    *)
      echo "::error::Unknown target in 'targets'. Accepted values: claude, codex, copilot, all, both."
      exit 1
      ;;
  esac
done

targets=""
if [ "${wants_claude}${wants_codex}${wants_copilot}" = "111" ]; then
  targets="all"
else
  if [ "$wants_claude" = 1 ]; then targets="claude"; fi
  if [ "$wants_codex" = 1 ]; then targets="${targets} codex"; fi
  if [ "$wants_copilot" = 1 ]; then targets="${targets} copilot"; fi
fi
if [ -z "$targets" ]; then
  echo "::error::'targets' names no target. Accepted values: claude, codex, copilot, all, both."
  exit 1
fi

if [ ! -d "$skill_path" ]; then
  echo "::warning::Skills directory '${skill_path}' does not exist. Nothing to validate."
  {
    echo "total=0"
    echo "errors=0"
    echo "warnings=0"
  } >>"$GITHUB_OUTPUT"
  exit 0
fi

# ---- run validation (JSON output) ------------------------------------------
# Print a file for debugging, with nothing the runner obeys. It ends a line at
# a carriage return too, and takes the older `##[command]` form anywhere in one.
show_raw() {
  head -n 20 "$1" | tr '\r' ' ' | sed -e 's/##\[/## [/g' -e 's/^/| /' >&2 || true
}

# Set when a run failed without an error-level issue to show for it.
unexplained_failure=0

# validate_target TARGET: append the JSON array for one target to $json_out.
validate_target() {
  local raw_out="${tmp_dir}/skrills-validate.raw"
  local err_out="${tmp_dir}/skrills-validate.err"
  local one_out="${tmp_dir}/skrills-validate.one"
  local validate_exit=0

  # RUST_LOG=off should silence tracing logs on stdout, but CI runners that
  # export RUST_LOG can re-enable them, so they are ALSO stripped below.
  # Stderr goes to its own file so it never mixes into the JSON stream.
  RUST_LOG=off skrills validate \
    --skill-dir "$skill_path" \
    --target "$1" \
    --format json \
    >"$raw_out" 2>"$err_out" || validate_exit=$?

  # skrills prepends human-readable noise: an unconfigured runner prints a
  # "Skrills is not configured on this system." banner, and tracing may emit
  # ISO-8601-timestamped log lines. The JSON document begins at the first line
  # that opens an array or object, so drop everything before it, then strip
  # any timestamped log lines interleaved within.
  awk 'p || /^[[{]/ { p = 1; print }' "$raw_out" |
    grep -vE '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z' >"$one_out" || true

  # A failed validation still prints its results; a crash prints none.
  if [ "$validate_exit" -ne 0 ] && [ ! -s "$one_out" ]; then
    echo "::error::skrills validate exited with code ${validate_exit}"
    show_raw "$err_out"
    exit 1
  fi

  # `jq empty` would accept an empty file and pass with nothing validated.
  if ! jq -e 'type == "array"' "$one_out" >/dev/null 2>&1; then
    echo "::error::skrills validate did not produce a JSON array after log stripping."
    echo "----- raw validate output (first 20 lines) -----" >&2
    show_raw "$raw_out"
    exit 1
  fi
  # A skill that cannot be read is reported on stderr only, so without this
  # check it would pass as valid.
  if [ "$validate_exit" -ne 0 ] &&
    ! jq -e 'any(.[].issues[]; .severity == "Error")' "$one_out" >/dev/null; then
    unexplained_failure=1
    echo "::error::skrills validate failed (exit ${validate_exit}) for a reason other than an issue below. See the log."
    show_raw "$err_out"
  fi
  cat "$one_out" >>"$json_out"
}

: >"$json_out"
for target in $targets; do
  validate_target "$target"
done

# ---- emit annotations -------------------------------------------------------
# One entry per skill, with the issues of every target.
merged="${tmp_dir}/skrills-validate.merged.json"
jq -s 'add | group_by(.path) | map(.[0] + {issues: (map(.issues) | add)})' \
  "$json_out" >"$merged"

total=$(jq 'length' "$merged")
error_count=$(jq '[.[].issues[] | select(.severity == "Error")] | length' "$merged")
warning_count=$(jq '[.[].issues[] | select(.severity == "Warning")] | length' "$merged")

# The escapes are the ones @actions/core uses: a property also ends at `:` or
# `,`.
jq -r '
  def data: gsub("%"; "%25") | gsub("\r"; "%0D") | gsub("\n"; "%0A");
  def property: data | gsub(":"; "%3A") | gsub(","; "%2C");
  .[] as $skill | $skill.issues[]
  | ({"Error": "error", "Warning": "warning"}[.severity] // "notice") as $level
  | (if .line then ",line=\(.line)" else "" end) as $line
  | (if .suggestion then " (suggestion: \(.suggestion))" else "" end) as $hint
  | "::\($level) file=\($skill.path | property)\($line)"
    + ",title=\("skrills validate (\($skill.name))" | property)"
    + "::\("[\(.target)] \(.message)\($hint)" | data)"
' "$merged"

# ---- summary ----------------------------------------------------------------
{
  echo "total=${total}"
  echo "errors=${error_count}"
  echo "warnings=${warning_count}"
} >>"$GITHUB_OUTPUT"

echo "--- Validation Summary ---"
echo "Skills validated: ${total}"
echo "Errors:           ${error_count}"
echo "Warnings:         ${warning_count}"

if [ "$unexplained_failure" = 1 ] && [ "$strict" = "true" ]; then
  exit 1
fi

if [ "$error_count" -gt 0 ] && [ "$strict" = "true" ]; then
  echo "::error::Validation failed with ${error_count} error(s) in strict mode."
  exit 1
fi

exit 0
