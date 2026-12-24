#!/usr/bin/env bash
# The files of a release are exactly the packages of packaging/rpm/packages.list: one of each,
# nothing else, named after what they contain. Whatever passes here gets signed, so a file that
# some job slipped in must stop the release. Reads name and architecture from the package, not
# from the file name. Needs rpm: run it in the almalinux:10 container.
#
#   check-packages.sh DIRECTORY VERSION      (PIDASH_ARCHES: for tests with only one)
set -euo pipefail
dir="${1:?check-packages.sh DIRECTORY VERSION}"
version="${2:?check-packages.sh: VERSION is missing}"
list="${PIDASH_PACKAGES:-$(cd "$(dirname "$0")/../../packaging/rpm" && pwd)/packages.list}"

want="$(awk -v arches="${PIDASH_ARCHES:-aarch64 x86_64}" '
  /^[[:space:]]*(#|$)/ { next }
  NF == 2 && $2 == "each" { n = split(arches, a, " "); for (i = 1; i <= n; i++) print $1 "." a[i]; next }
  NF == 2 && ($2 == "noarch" || $2 == "src") { print $1 "." $2; next }
  { print "check-packages: cannot read this line of packages.list: " $0 > "/dev/stderr"; exit 1 }' "$list" | sort)"

rc=0
have=()
shopt -s nullglob dotglob
for f in "$dir"/*; do
  if [ -L "$f" ] || [ ! -f "$f" ] || [[ $f != *.rpm ]]; then
    echo "check-packages: $f is not a package" >&2; rc=1; continue
  fi
  # A source package has no SOURCERPM.
  if ! info="$(rpm -qp --nosignature --qf '%{NAME} %{VERSION} %{RELEASE} %|SOURCERPM?{%{ARCH}}:{src}|' "$f" 2>/dev/null)"; then
    echo "check-packages: cannot read $f" >&2; rc=1; continue
  fi
  read -r name ver rel arch <<<"$info"
  if [ "$(basename "$f")" != "$name-$ver-$rel.$arch.rpm" ]; then
    echo "check-packages: $f contains $name-$ver-$rel.$arch" >&2; rc=1
  fi
  if [[ $name == pidash* ]] && [ "$ver" != "$version" ]; then
    echo "check-packages: $f has version $ver, the release is $version" >&2; rc=1
  fi
  have+=("$name.$arch")
done
got="$(printf '%s\n' "${have[@]}" | sort)"
if [ "$got" != "$want" ]; then
  echo "check-packages: $dir does not hold exactly the packages of packaging/rpm/packages.list" >&2
  comm -23 <(echo "$want") <(echo "$got") | sed 's/^/  missing: /' >&2
  comm -13 <(echo "$want") <(echo "$got" | uniq) | sed 's/^/  not in the list: /' >&2
  echo "$got" | uniq -d | sed 's/^/  more than once: /' >&2
  rc=1
fi
[ $rc -eq 0 ] && echo "check-packages: ok, ${#have[@]} packages"
exit $rc
