#!/usr/bin/env bash
# The public signing keys of the package source (packaging/keys, docs/release.md).
#
#   signing-keys.sh check          Both keys exist and are fit for a release; prints their
#                                  fingerprints, the one in use first.
#   signing-keys.sh prepare DIR    Puts both files into DIR for rpmbuild. If they are missing,
#                                  creates throwaway keys, so that everybody can build and test;
#                                  their private halves are deleted at once. With
#                                  PIDASH_RELEASE=1 missing keys are an error.
set -euo pipefail
keys="${PIDASH_KEYS:-$(cd "$(dirname "$0")/../../packaging" && pwd)/keys}"
names=(RPM-GPG-KEY-pidash RPM-GPG-KEY-pidash-next)

die() { echo "signing-keys: $*" >&2; exit 1; }

# Fingerprint of the single primary key in $1.
fingerprint() {
  local list home
  if grep -q 'PRIVATE KEY' "$1"; then die "$1 contains a PRIVATE key. Remove it and consider it stolen."; fi
  home="$(mktemp -d)"
  list="$(GNUPGHOME="$home" gpg --batch --show-keys --with-colons "$1" 2>/dev/null)" || die "cannot read $1"
  rm -rf "$home"
  awk -F: -v file="$1" '
    $1 == "pub" { n++; valid = $2; bits = $3; algo = $4; caps = $12; want = 1 }
    $1 == "fpr" && want { fpr = $10; want = 0 }
    $1 == "uid" { uid = uid $10 }
    END {
      if (n != 1) why = "must contain exactly one key"
      else if (valid ~ /[er]/) why = "is expired or revoked"
      else if (algo != 1 || bits < 3072) why = "must be an RSA key with at least 3072 bits"
      else if (caps !~ /[sS]/) why = "cannot sign"
      else if (uid ~ /throwaway/) why = "is a throwaway key"
      if (why) { print "signing-keys: " file " " why > "/dev/stderr"; exit 1 }
      print fpr
    }' <<<"$list"
}

check() {
  local n a b
  for n in "${names[@]}"; do
    [ -s "$keys/$n" ] || die "packaging/keys/$n is missing. A release needs both public keys: docs/release.md, \"Once: signing keys\"."
  done
  a="$(fingerprint "$keys/${names[0]}")"
  b="$(fingerprint "$keys/${names[1]}")"
  [ "$a" != "$b" ] || die "both files contain the same key"
  # Users compare the fingerprints with what dnf shows, so the guide must name these two.
  # PIDASH_KEYS: keys of a test, which are in no guide.
  if [ -z "${PIDASH_KEYS:-}" ]; then
    { grep -qF "| In use | \`$a\` |" "$keys/../../docs/install.md" && grep -qF "| Next | \`$b\` |" "$keys/../../docs/install.md"; } \
      || die "docs/install.md, \"Signing keys\", must list the fingerprints: | In use | \`$a\` | and | Next | \`$b\` |"
  fi
  printf '%s\n' "$a" "$b"
}

case "${1:-}" in
  check) check ;;
  prepare)
    dir="${2:?signing-keys.sh prepare DIR}"
    if [ "${PIDASH_RELEASE:-0}" = 1 ] || [ -e "$keys/${names[0]}" ] || [ -e "$keys/${names[1]}" ]; then
      check >/dev/null
      cp "${names[@]/#/$keys/}" "$dir/"
      exit 0
    fi
    echo "signing-keys: no keys in packaging/keys, using throwaway keys (test build only)" >&2
    GNUPGHOME="$(mktemp -d)"; export GNUPGHOME
    trap 'rm -rf "$GNUPGHOME"' EXIT
    for n in "${names[@]}"; do
      gpg --batch --quiet --passphrase '' --quick-gen-key "$n throwaway <$n@example.invalid>" rsa3072 sign never 2>/dev/null
      gpg --batch --armor --export "$n@example.invalid" >"$dir/$n"
    done
    gpgconf --kill all ;;
  *) echo "Usage: signing-keys.sh check | prepare DIR" >&2; exit 2 ;;
esac
