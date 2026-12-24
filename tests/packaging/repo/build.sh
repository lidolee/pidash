#!/bin/bash
# Runs in a container (test-repo.sh): builds the releases below and signs each one the way
# release.yml does. /w/out/tree/vX.Y.Z = files of a release, /w/out/site/VERSION = project page
# after that release.
set -euo pipefail
dnf -q -y install rpm-build rpm-sign createrepo_c gnupg2 systemd-rpm-macros openssl >/dev/null 2>&1
S=/w/new/.github/scripts
export PIDASH_ARCHES; PIDASH_ARCHES="$(uname -m)"
export GNUPGHOME=/root/keys; mkdir -m 700 $GNUPGHOME
for k in a b c; do
  gpg -q --batch --passphrase "secret $k" --quick-gen-key "PiDash test $k <$k@example.invalid>" rsa3072 sign never 2>/dev/null
  gpg --armor --export "$k@example.invalid" >/root/$k.pub
  gpg --batch --pinentry-mode loopback --passphrase "secret $k" --armor --export-secret-keys "$k@example.invalid" >/root/$k.sec
done
mkdir -p /root/ab /root/bc
cp /root/a.pub /root/ab/RPM-GPG-KEY-pidash; cp /root/b.pub /root/ab/RPM-GPG-KEY-pidash-next
cp /root/b.pub /root/bc/RPM-GPG-KEY-pidash; cp /root/c.pub /root/bc/RPM-GPG-KEY-pidash-next
# The key of before stays known to the release, so that the versions signed with it stay listed.
mkdir /root/bc/retired; cp /root/a.pub /root/bc/retired/RPM-GPG-KEY-pidash-1
# As after a key that was thrown away.
mkdir /root/bc-only; cp /root/bc/RPM-GPG-KEY-* /root/bc-only/
cp /root/a.pub /w/out/a.pub

# Instead of the compiler: puts the stand-in where Cargo would put the program.
mkdir /root/bin
cat >/root/bin/cargo <<'C'
#!/bin/bash
mkdir -p target/release && sed "s/@BAD@/$QUALITY/" /w/new/tests/packaging/repo/pidash-standin.py >target/release/pidash
C
chmod +x /root/bin/cargo; export PATH=/root/bin:$PATH

build() { # <version> <old|new> <good|bad> <keys> [<version of yt-dlp>]
  local v=$1 top=/root/build-$1; export QUALITY=$3
  mkdir -p "$top/SOURCES"
  cp -a "/w/$2" "$top/pidash-$v"; sed -i "s/^Version: .*/Version:        $v/" "$top/pidash-$v/packaging/rpm/pidash.spec"
  [ -z "${5:-}" ] || sed -i "s/^%global ytdlp_version .*/%global ytdlp_version $5/" "$top/pidash-$v/packaging/rpm/pidash.spec"
  tar czf "$top/SOURCES/pidash-$v.tar.gz" -C "$top" "pidash-$v"
  cp /ff/{ffmpeg,ffprobe,ffmpeg-LICENSE.txt} "$top/SOURCES/"
  printf '#!/bin/bash\necho stand-in\n' >"$top/SOURCES/yt-dlp"
  PIDASH_KEYS=/root/$4 bash $S/signing-keys.sh prepare "$top/SOURCES"
  rpmbuild -bb --nodeps --define "_topdir $top" --define '_binary_payload w1.zstdio' \
    "$top/pidash-$v/packaging/rpm/pidash.spec" >"$top/log" 2>&1 || { tail -30 "$top/log"; return 1; }
}
# Stand-ins for Snapcast: every release carries its packages (packaging/rpm/packages.list), built
# once and then taken over from the release before, as release.yml does.
snap=/root/snap; mkdir -p $snap
{ printf '%%global debug_package %%{nil}\nName: snapcast\nVersion: 0.1\nRelease: 1\nSummary: s\nLicense: MIT\n%%description\ns\n'
  for n in snapserver snapclient; do printf '%%package -n %s\nSummary: s\n%%description -n %s\ns\n%%files -n %s\n' $n $n $n; done
} >$snap/s.spec
rpmbuild -ba --define "_topdir $snap" $snap/s.spec >/root/log 2>&1 || { tail -30 /root/log; exit 1; }

publish() { # <version> <keys> <signing key> [old]
  local last list=/w/new/packaging/rpm/packages.list
  mkdir -p /w/out/tree
  last="$(find /w/out/tree -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n 1)"
  # Only now: the metadata names every version in the tree.
  mkdir -p "/w/out/tree/v$1"; mv "/root/build-$1"/RPMS/*/*.rpm "/w/out/tree/v$1/"; rm -rf "/root/build-$1"
  if [ -n "$last" ]; then cp "$last"/snap*.rpm "/w/out/tree/v$1/"; else cp $snap/RPMS/*/*.rpm $snap/SRPMS/*.rpm "/w/out/tree/v$1/"; fi
  # The older version was released with the packages it had then.
  if [ "${4:-}" = old ]; then
    list=/root/old.list
    while read -r n kind; do
      case $n in '#'*|'') continue ;; esac
      compgen -G "/w/out/tree/v$1/$n-[0-9]*" >/dev/null && echo "$n $kind"
    done </w/new/packaging/rpm/packages.list >$list
  fi
  PIDASH_PACKAGES=$list PIDASH_KEYS=/root/$2 PIDASH_SIGNING_KEY="$(cat "/root/$3.sec")" PIDASH_SIGNING_PASSPHRASE="secret $3" \
    bash $S/sign.sh /w/out/tree "$1" "/w/out/site/$1" | tee "/root/sign-$1.log"
}
jobs=()
build 0.12.0 old good ab & jobs+=($!)
build 0.12.9 new bad  ab & jobs+=($!)
build 0.13.0 new good ab & jobs+=($!)
build 0.14.0 new bad  ab & jobs+=($!)
# With a newer yt-dlp, and the key changes: signed with the next one, which the devices already know.
build 0.15.0 new good bc 2099.01.01 & jobs+=($!)
build 0.16.0 new good bc 2099.01.01 & jobs+=($!)
for j in "${jobs[@]}"; do wait "$j"; done
publish 0.12.0 ab a old
for v in 0.12.9 0.13.0 0.14.0; do publish $v ab a; done
for v in 0.15.0 0.16.0; do publish $v bc b; done
bash $S/check-file-moves.sh /w/out/tree/v0.12.0 /w/out/tree/v0.13.0

# A file that changes its package needs Conflicts.
mini() { # <directory> <version> <package with the file> <line for pidash-b>
  local top=/root/mini
  rm -rf $top; mkdir -p $top "$1"
  { printf 'Name: pidash-a\nVersion: %s\nRelease: 1\nSummary: a\nLicense: MIT\nBuildArch: noarch\n%%description\na\n' "$2"
    printf '%%package -n pidash-b\nSummary: b\n%s\n%%description -n pidash-b\nb\n%%install\nmkdir -p %%{buildroot}/opt; touch %%{buildroot}/opt/f\n' "$4"
    if [ "$3" = a ]; then printf '%%files\n/opt/f\n%%files -n pidash-b\n'; else printf '%%files\n%%files -n pidash-b\n/opt/f\n'; fi
  } >$top/m.spec
  rpmbuild -bb --define "_topdir $top" $top/m.spec >/dev/null 2>&1; mv $top/RPMS/noarch/*.rpm "$1/"
}
mini /tmp/m1 1 a ''; mini /tmp/m2 2 b ''; mini /tmp/m3 2 b 'Conflicts: pidash-a < 2'
if bash $S/check-file-moves.sh /tmp/m1 /tmp/m2 2>/dev/null; then echo "FAIL - moved file not noticed"; exit 1; fi
bash $S/check-file-moves.sh /tmp/m1 /tmp/m3

# Only the packages of packaging/rpm/packages.list get a signature, and old releases are listed
# only while their key is known.
fails() { # <what> <command...>: must fail
  local what=$1; shift
  if "$@" >/root/log 2>&1; then echo "FAIL - $what"; exit 1; fi
}
sign_bc() { PIDASH_KEYS=/root/bc PIDASH_SIGNING_KEY="$(cat /root/b.sec)" PIDASH_SIGNING_PASSPHRASE='secret b' bash $S/sign.sh "$@"; }
tree() { rm -rf /tmp/t; mkdir -p /tmp/t; cp -a /w/out/tree/v0.15.0 /w/out/tree/v0.16.0 /tmp/t/; }
[ "$(cat /root/sign-0.1[456].0.log | grep -c 'no longer listed')" = 0 ] || { echo "FAIL - a release with a known key was left out"; exit 1; }
tree; cp -a /w/out/tree/v0.14.0 /tmp/t/
PIDASH_KEYS=/root/bc-only PIDASH_SIGNING_KEY="$(cat /root/b.sec)" PIDASH_SIGNING_PASSPHRASE='secret b' bash $S/sign.sh /tmp/t 0.16.0 /tmp/site >/root/log 2>&1 \
  || { echo "FAIL - a release after a thrown-away key is refused"; tail /root/log; exit 1; }
n="$(find /tmp/t/v0.15.0 /tmp/t/v0.16.0 -name '*.rpm' ! -name '*.src.rpm' ! -path '*/v0.15.0/snap*' | wc -l)"
{ [ "$(grep -c 'v0.14.0 is no longer listed' /root/log)" = 1 ] && grep -q "x86_64: $n packages\|aarch64: $n packages" /root/log; } \
  || { echo "FAIL - a release signed with a thrown-away key is still listed"; cat /root/log; exit 1; }
tree; sign_bc /tmp/t 0.16.0 /tmp/site >/root/log 2>&1 || { echo "FAIL - a clean release is refused"; tail /root/log; exit 1; }
tree; cp /tmp/m1/pidash-a-1-1.noarch.rpm /tmp/t/v0.16.0/
fails "a package that is not in the list got signed" sign_bc /tmp/t 0.16.0 /tmp/site
grep -q 'not in the list: pidash-a.noarch' /root/log || { echo "FAIL - the extra package is not named"; cat /root/log; exit 1; }
tree; rm /tmp/t/v0.16.0/pidash-sounds-*.rpm
fails "a release without one of its packages got signed" sign_bc /tmp/t 0.16.0 /tmp/site
tree; mv /tmp/t/v0.16.0/pidash-lights-0.16.0-1.el10.noarch.rpm /tmp/t/v0.16.0/pidash-lights-0.16.0-2.el10.noarch.rpm
fails "a file named differently from its content got signed" sign_bc /tmp/t 0.16.0 /tmp/site
tree; cp /w/out/tree/v0.15.0/pidash-lights-*.rpm /tmp/t/v0.16.0/
fails "a package of another version got signed" sign_bc /tmp/t 0.16.0 /tmp/site
tree; : >/tmp/t/v0.16.0/notes.txt
fails "a file that is no package got through" sign_bc /tmp/t 0.16.0 /tmp/site
tree; f="$(echo /tmp/t/v0.15.0/pidash-lights-*.rpm)"; printf XXXX | dd of="$f" bs=1 seek=$(($(stat -c %s "$f") - 100)) conv=notrunc 2>/dev/null
fails "a changed package of a previous release got listed" sign_bc /tmp/t 0.16.0 /tmp/site
tree; rpmsign --delsign /tmp/t/v0.15.0/pidash-lights-*.rpm >/dev/null
fails "an unsigned package of a previous release got listed" sign_bc /tmp/t 0.16.0 /tmp/site
echo "sign.sh: refuses what does not belong"

# A wrong key must not get through.
if PIDASH_KEYS=/root/ab PIDASH_SIGNING_KEY="$(cat /root/c.sec)" PIDASH_SIGNING_PASSPHRASE='secret c' \
  bash $S/sign.sh /w/out/tree 0.13.0 /tmp/no >/dev/null 2>&1; then echo "FAIL - signed with a wrong key"; exit 1; fi
if PIDASH_RELEASE=1 PIDASH_KEYS=/nonexistent bash $S/signing-keys.sh prepare /tmp 2>/dev/null; then
  echo "FAIL - release without keys"; exit 1; fi

# Certificate for the addresses of GitHub, trusted only by the test device.
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj /CN=pidash-test \
  -addext 'subjectAltName=DNS:lidolee.github.io,DNS:github.com,DNS:release-assets.githubusercontent.com' \
  -keyout /w/out/tls.key -out /w/out/tls.crt 2>/dev/null
# Radio: the stations send MP3; AAC and HE-AAC as a reserve for others.
mkdir /w/out/radio
/ff/ffmpeg -v error -f lavfi -i 'sine=440:d=3' -c:a libmp3lame -b:a 128k /w/out/radio/a.mp3
/ff/ffmpeg -v error -f lavfi -i 'sine=440:d=3' -c:a aac -f adts /w/out/radio/a.aac
