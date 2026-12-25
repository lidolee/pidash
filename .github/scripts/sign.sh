#!/usr/bin/env bash
# Signs the packages of a release and the metadata of the package source. Runs in the only job
# that sees the private key (release.yml, job `sign`), inside the almalinux:10 container; it
# builds nothing and executes nothing from the packages.
#
#   sign.sh TREE VERSION OUT
#
# TREE/vX.Y.Z/*.rpm   the new release (not signed yet) and the previous ones
# OUT/el10/ARCH/      metadata, signed
# Environment: PIDASH_SIGNING_KEY (armored private key), PIDASH_SIGNING_PASSPHRASE (may be
# empty), PIDASH_RELEASES (address of the releases).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
tree="$(realpath "${1:?sign.sh TREE VERSION OUT}")"
version="${2:?sign.sh: VERSION is missing}"
out="${3:?sign.sh: OUT is missing}"
keys="${PIDASH_KEYS:-$here/../../packaging/keys}"
new="$tree/v$version"
[ -d "$new" ] || { echo "sign.sh: $new is missing" >&2; exit 1; }
: "${PIDASH_SIGNING_KEY:?the secret PIDASH_SIGNING_KEY is not set (docs/release.md)}"

# In memory only and gone at the end.
GNUPGHOME="$(mktemp -d -p /dev/shm)"; export GNUPGHOME
trap 'gpgconf --kill all; rm -rf "$GNUPGHOME"' EXIT
printf '%s' "${PIDASH_SIGNING_PASSPHRASE:-}" >"$GNUPGHOME/passphrase"
export GPG_TTY=""
gpg_args=(--batch --pinentry-mode loopback --passphrase-file "$GNUPGHOME/passphrase")
gpg "${gpg_args[@]}" --quiet --import <<<"$PIDASH_SIGNING_KEY"
unset PIDASH_SIGNING_KEY PIDASH_SIGNING_PASSPHRASE

want="$(PIDASH_KEYS="$keys" bash "$here/signing-keys.sh" check)"
want="${want%%$'\n'*}" # the first line; `| head` would now and then kill the script with SIGPIPE
have="$(gpg --batch --list-secret-keys --with-colons | awk -F: '$1 == "sec" { p = 1 } p && $1 == "fpr" { print $10; p = 0 }')"
[ "$have" = "$want" ] || {
  echo "sign.sh: the secret is not the private half of packaging/keys/RPM-GPG-KEY-pidash" >&2
  echo "  secret: ${have:-none}  file: $want" >&2; exit 1; }

# A database of its own that knows only our keys.
db="$GNUPGHOME/rpmdb"; mkdir "$db"
rpmkeys --dbpath "$db" --import "$keys/RPM-GPG-KEY-pidash" "$keys/RPM-GPG-KEY-pidash-next"
signed() { rpmkeys --dbpath "$db" --define '_pkgverify_level all' --checksig "$1" >/dev/null 2>&1; }
# For the previous releases: also the keys of before (packaging/keys/retired), which devices
# that have not updated yet still use.
old_db="$GNUPGHOME/rpmdb-old"; mkdir "$old_db"
rpmkeys --dbpath "$old_db" --import "$keys/RPM-GPG-KEY-pidash" "$keys/RPM-GPG-KEY-pidash-next"
for k in "$keys"/retired/*; do
  [ -f "$k" ] || continue
  if grep -q 'PRIVATE KEY' "$k"; then echo "sign.sh: $k contains a PRIVATE key" >&2; exit 1; fi
  grep -q 'BEGIN PGP PUBLIC KEY BLOCK' "$k" && rpmkeys --dbpath "$old_db" --import "$k"
done
signed_before() { rpmkeys --dbpath "$old_db" --define '_pkgverify_level all' --checksig "$1" >/dev/null 2>&1; }
# Complete and signed, but with a key that is in neither place.
other_key() {
  local out
  out="$(rpmkeys --dbpath "$old_db" --checksig -v "$1" 2>&1)" || :
  grep -q ': NOKEY$' <<<"$out" && ! grep -q ': BAD' <<<"$out"
}

# Only the packages of packaging/rpm/packages.list get a signature, whatever else a job of this
# run has put into the directory.
bash "$here/check-packages.sh" "$new" "$version"

shopt -s nullglob
# The previous releases are listed again, so every file of them must carry a signature of one
# of the two keys or of a key of before. A release signed with a key that is in neither place
# (one that was thrown away because it may be in the wrong hands) is left out of the list.
# Anything else, a file without signature or a changed one, stops the release.
unlisted=()
for d in "$tree"/v*/; do
  d="${d%/}"
  [ "$d" != "$new" ] || continue
  old=0
  for f in "$d"/*.rpm; do
    signed_before "$f" && continue
    other_key "$f" || { echo "sign.sh: $f of a previous release has no valid signature" >&2; exit 1; }
    old=1
  done
  [ $old -eq 0 ] && continue
  echo "sign.sh: $(basename "$d") is no longer listed: signed with a key that is neither in packaging/keys nor in packaging/keys/retired"
  unlisted+=("$(basename "$d")")
done
export PIDASH_UNLISTED="${unlisted[*]}"
for f in "$new"/*.rpm; do
  # Snapcast is taken over from the previous release unless its version has changed. Signing it
  # again would change the file under the same version.
  signed "$f" && continue
  # After a change of key, Snapcast still carries the signature of the old one, and rpmsign
  # does not put a second one next to it.
  rpmsign --delsign "$f" >/dev/null
  rpmsign --define "_gpg_name $want" \
    --define "_gpg_sign_cmd_extra_args ${gpg_args[*]}" --addsign "$f" >/dev/null
  signed "$f" || { echo "sign.sh: invalid signature on $f" >&2; exit 1; }
done

bash "$here/repo-metadata.sh" "$tree" "$version" "$out"
for md in "$out"/el10/*/repodata/repomd.xml; do
  gpg "${gpg_args[@]}" --yes --local-user "$want" --armor --detach-sign "$md"
  gpg --batch --verify "$md.asc" "$md" 2>/dev/null
done
echo "sign.sh: signed $(set -- "$new"/*.rpm; echo $#) packages and the metadata with $want"
