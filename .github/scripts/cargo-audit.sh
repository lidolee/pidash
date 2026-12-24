#!/usr/bin/env bash
# Runs cargo-audit directly (without rustsec/audit-check) and formats the result for
# GitHub Actions.
#
# Why not audit-check: the action reports warnings as a check run, which needs
# checks:write. With the read-only token of this CI, mere warnings turn into a failed job
# ("Resource not accessible by integration"). It also compiles cargo-audit from source on
# every run.
#
# Exit codes of cargo-audit (v0.23.0, src/commands/audit.rs and src/presenter.rs):
#   0  no vulnerability, even if there are warnings (unmaintained / unsound / yanked /
#      notice), as long as no --deny is set
#   1  at least one vulnerability (vulnerabilities.found)
#   2  tool error (lockfile unreadable, advisory database not available, ...)
# This job fails on vulnerabilities and on tool errors. Warnings pass, but show up as
# ::warning annotations and in the job summary ($GITHUB_STEP_SUMMARY).
#
# Usage: cargo-audit.sh [LOCKFILE]            (default: Cargo.lock)
#   CARGO_AUDIT_BIN   path to the binary (default: cargo-audit from PATH)
#   CARGO_AUDIT_JSON  evaluate an existing JSON report instead of running cargo-audit
#                     (for testing this script); requires CARGO_AUDIT_RC.
set -euo pipefail

lock="${1:-Cargo.lock}"
bin="${CARGO_AUDIT_BIN:-cargo-audit}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"

if [ -n "${CARGO_AUDIT_JSON:-}" ]; then
  json="$CARGO_AUDIT_JSON"
  rc="${CARGO_AUDIT_RC:?CARGO_AUDIT_RC is not set}"
else
  json="$(mktemp)"
  trap 'rm -f "$json"' EXIT
  "$bin" --version
  rc=0
  # Call the binary directly, not `cargo audit`: the rustup proxy would first install the
  # toolchain from rust-toolchain.toml.
  "$bin" audit --file "$lock" --json > "$json" || rc=$?
fi

# Without a valid report there is no verdict, so fail.
if ! jq -e '.vulnerabilities | has("found")' "$json" >/dev/null 2>&1; then
  echo "::error title=cargo-audit::no usable report (exit code ${rc}): tool error, see log"
  exit 1
fi

vulns="$(jq -r '.vulnerabilities.count' "$json")"
warns="$(jq -r '[.warnings[]?[]] | length' "$json")"

# Annotations: neutralize line breaks and percent signs in titles.
jq -r --arg lock "$lock" '
  def clean: tostring | gsub("[\r\n]+"; " ") | gsub("%"; "%25");
  (.vulnerabilities.list[]? |
     "::error file=\($lock),title=cargo-audit vulnerability \(.advisory.id)::\(.package.name) \(.package.version): \(.advisory.title | clean) – \(.advisory.url // "" | clean)"),
  (.warnings[]?[] |
     "::warning file=\($lock),title=cargo-audit \(.kind)::\(.package.name) \(.package.version)" +
     (if .advisory then ": \(.advisory.id) \(.advisory.title | clean) – \(.advisory.url // "" | clean)"
      else " (yanked from crates.io)" end))
' "$json"

{
  echo "### cargo-audit (\`${lock}\`)"
  echo
  echo "Advisory DB: $(jq -r '.database."last-commit" // "?"' "$json") · $(jq -r '.database."advisory-count" // "?"' "$json") advisories · $(jq -r '.lockfile."dependency-count" // "?"' "$json") dependencies checked"
  echo
  echo "**Vulnerabilities: ${vulns}** (fail the job) · **Warnings: ${warns}** (informational)"
  if [ "$vulns" != 0 ] || [ "$warns" != 0 ]; then
    echo
    echo "| Kind | Crate | Version | Advisory | Title |"
    echo "|---|---|---|---|---|"
    jq -r '
      def cell: tostring | gsub("[\r\n]+"; " ") | gsub("\\|"; "\\|");
      (.vulnerabilities.list[]? |
         "| **vulnerability** | \(.package.name) | \(.package.version) | [\(.advisory.id)](https://rustsec.org/advisories/\(.advisory.id).html) | \(.advisory.title | cell) |"),
      (.warnings[]?[] |
         "| \(.kind) | \(.package.name) | \(.package.version) | " +
         (if .advisory then "[\(.advisory.id)](https://rustsec.org/advisories/\(.advisory.id).html) | \(.advisory.title | cell) |"
          else "– | yanked from crates.io |" end))
    ' "$json"
  fi
} | tee -a "$summary"

if [ "$vulns" != 0 ] || [ "$(jq -r '.vulnerabilities.found' "$json")" = true ]; then
  echo "cargo-audit: ${vulns} vulnerability(ies) in ${lock}, failing the job" >&2
  exit 1
fi
if [ "$rc" -ne 0 ]; then
  # The report lists no vulnerability, but cargo-audit failed: do not let that pass.
  echo "::error title=cargo-audit::exit code ${rc} without a reported vulnerability: tool error, see log"
  exit 1
fi
echo "cargo-audit: no vulnerabilities, ${warns} warning(s)"
