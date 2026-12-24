#!/usr/bin/env bash
# A file that moves from package A to package B makes going back fail, because the old A and the
# new B both contain it. `Conflicts: A < VERSION` in B solves that: dnf then removes B.
# Compares the packages of two releases and fails if such a line is missing.
#
#   check-file-moves.sh OLD-DIRECTORY NEW-DIRECTORY      (directories with *.rpm)
set -euo pipefail
old="${1:?check-file-moves.sh OLD NEW}"; new="${2:?check-file-moves.sh OLD NEW}"

files() { # <directory>: "architecture path package file" for every file
  local f
  for f in "$1"/pidash*.rpm; do
    case $f in *.src.rpm) continue ;; esac
    rpm -qp --qf "[%{=ARCH} %{FILENAMES} %{=NAME} $f %{FILEMODES:perms}\n]" "$f" 2>/dev/null
  done | awk '$5 !~ /^d/ { print $1 "|" $2 "|" $3 "|" $4 }'
}

rc=0
while IFS='|' read -r path from to file; do
  # The previous version of $from must be outside: "Conflicts: from < version".
  if ! grep -Eq "^$from < " <<<"$(rpm -qp --conflicts "$file" 2>/dev/null)"; then
    echo "check-file-moves: $path moved from $from to $to, which lacks 'Conflicts: $from < VERSION'" >&2
    rc=1
  fi
done < <(awk -F'|' '
  NR == FNR { owner[$2] = $3; next }
  ($2 in owner) && owner[$2] != $3 { print $2 "|" owner[$2] "|" $3 "|" $4 }' \
  <(files "$old") <(files "$new") | sort -u)
[ $rc -eq 0 ] && echo "check-file-moves: ok"
exit $rc
