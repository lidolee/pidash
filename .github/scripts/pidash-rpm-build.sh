#!/usr/bin/env bash
# Builds and tests the pidash RPM. Runs INSIDE the almalinux:10 container (called through
# el10.sh run by .github/workflows/rpm-build.yml). Release (release.yml, job `build`)
# and pull request check (ci.yml, job `rpm-proof`) share it, so they cannot drift apart.
#
# Expects in the working directory /work: pidash-${V}.tar.gz (git archive), yt-dlp,
# yt-dlp.sha256, ffmpeg, ffprobe, ffmpeg-LICENSE.txt, RPM-GPG-KEY-* (rpm-sources.sh).
# Environment: V = version (from check-version.sh); RPM_FAST_PAYLOAD, see below.
# Result: /work/dist/*.rpm
#
# The RPM paths under /root/rpmbuild contain no spaces, so word splitting of the $(find ...)
# output is intended, and so is `ls | grep` over the unit files (only prints them).
# shellcheck disable=SC2010,SC2044,SC2046
set -euo pipefail
: "${V:?version V is not set}"

echo "::group::Install build dependencies"
bash /work/.github/scripts/dnf.sh -y install cargo rust alsa-lib-devel pkgconf-pkg-config gcc \
               rpm-build systemd-rpm-macros >/dev/null
cat /etc/almalinux-release; cargo --version; rustc --version
echo "::endgroup::"

echo "::group::rpmbuild (release, feature audio, --locked)"
mkdir -p /root/rpmbuild/{SOURCES,SPECS,BUILD,RPMS,SRPMS}
cp "pidash-${V}.tar.gz" /root/rpmbuild/SOURCES/
# Source1-6: bundled yt-dlp + ffmpeg + ffprobe (SHA256-verified on the host), public keys.
cp yt-dlp ffmpeg ffprobe ffmpeg-LICENSE.txt RPM-GPG-KEY-pidash RPM-GPG-KEY-pidash-next /root/rpmbuild/SOURCES/
cp packaging/rpm/pidash.spec /root/rpmbuild/SPECS/
# RPM_FAST_PAYLOAD=1 (test builds only, never for a release): compress lightly instead of
# with the distro default. Packing yt-dlp/ffmpeg otherwise takes about 2 minutes per run;
# content, scriptlets and installation are the same.
payload=()
if [ "${RPM_FAST_PAYLOAD:-0}" = 1 ]; then
  payload=(--define "_binary_payload w1.zstdio" --define "_source_payload w1.zstdio")
fi
# No source RPM: it would contain the programs of one architecture. The source of a version is its
# tag, that of yt-dlp and ffmpeg is attached to the release (third-party-sources.sh).
rpmbuild -bb "${payload[@]}" /root/rpmbuild/SPECS/pidash.spec
echo "::endgroup::"

echo "::group::CHECK: rpm -qlp (file list)"
find /root/rpmbuild/RPMS -name "*.rpm" -print
for r in $(find /root/rpmbuild/RPMS -name "*.rpm" | sort); do
  echo "----- $r -----"
  rpm -qlp "$r"
done
echo "::endgroup::"

echo "::group::CHECK: Requires + scriptlets (main package)"
MAIN=$(find /root/rpmbuild/RPMS -name "pidash-${V}-*.rpm" | head -1)
rpm -qp --requires "$MAIN"
echo "--- scripts ---"
rpm -qp --scripts "$MAIN"
echo "::endgroup::"

echo "::group::CHECK: test installation in the container"
# First what a device without EPEL gets: the main package and what it requires. The radio has
# to play with that, so its ffmpeg is where the service looks for it.
bash /work/.github/scripts/dnf.sh -y install \
  $(find /root/rpmbuild/RPMS -name "pidash-${V}-*.rpm" -o -name "pidash-ffmpeg-*.rpm" -o -name "pidash-release-*.rpm") >/dev/null
if rpm -q pidash-youtube || rpm -q pidash-ytdlp; then exit 1; fi
ff="$(sed -n 's/^Environment=PIDASH_FFMPEG=//p' /usr/lib/systemd/system/pidash.service)/ffmpeg"
"$ff" -hide_banner -version | head -1
"$ff" -v error -f lavfi -i "sine=frequency=440:duration=1" -c:a libmp3lame /tmp/radio.mp3
test "$("$ff" -v error -i /tmp/radio.mp3 -f f32le -ar 48000 -ac 2 - | wc -c)" -gt 300000; echo "decodes mp3 without pidash-ytdlp"
rm /tmp/radio.mp3
cat /etc/yum.repos.d/pidash.repo; dnf -q repolist --enabled | grep '^pidash '
# pidash-screen needs cage and chromium from EPEL (and EPEL needs CRB).
bash /work/.github/scripts/dnf.sh -y install epel-release >/dev/null
bash /work/.github/scripts/dnf.sh -y --enablerepo=crb install $(find /root/rpmbuild/RPMS -name "*.rpm") >/dev/null
echo "installed pidash binary:"; command -v pidash; ls -l /usr/bin/pidash; file /usr/bin/pidash
echo "appliance user:"; id pidash
echo "system unit:"; test -f /usr/lib/systemd/system/pidash.service; echo OK
echo "user units:"; ls -1 /usr/lib/systemd/user/ | grep -E "geb-|dirigera"
echo "tmpfiles:"; cat /usr/lib/tmpfiles.d/pidash-snapaudio.conf
echo "config:"; ls -l /usr/share/pidash/pidash.toml.example /etc/pidash/audio.conf; test ! -e /etc/pidash/pidash.toml || ls -l /etc/pidash/pidash.toml
echo "data dirs:"; ls -ld /var/lib/pidash /var/lib/pidash/assets /var/lib/pidash/media
echo "assets env in unit:"; grep -E "PIDASH_ASSETS|PIDASH_CALENDARS" /usr/lib/systemd/system/pidash.service
echo "uid drop-in (from %post):"; cat /etc/systemd/system/pidash.service.d/10-runtime-dir.conf; echo "  -> expected: /run/user/$(id -u pidash)"
echo "calls to prayer (same files as in the repository):"
(cd /usr/share/pidash/assets && sha256sum -- *.mp3) | (cd /work/packaging/sounds && sha256sum -c -)
echo "lights:"; ls -l /usr/libexec/pidash/dirigera-daemon.py
# As on a new device: enabled, and the key directories exist before the first start
# (otherwise InaccessiblePaths in pidash.service has no effect).
systemctl --global is-enabled dirigera-daemon.service
test -d /home/pidash/.config/dirigera; test -d /home/pidash/.config/hue
# The WirePlumber setting is linked by %post as the user pidash, also where no systemd runs
# (as while the image is built).
echo "WirePlumber setting:"; ls -l /home/pidash/.config/wireplumber/wireplumber.conf.d/50-pidash-headless.conf
test "$(stat -c %U /home/pidash/.config/wireplumber/wireplumber.conf.d/50-pidash-headless.conf)" = pidash
test "$(readlink /home/pidash/.config/wireplumber/wireplumber.conf.d/50-pidash-headless.conf)" = /usr/share/pidash/wireplumber/50-pidash-headless.conf
test -L /usr/lib/systemd/user/wireplumber.service.wants/pidash-headless.service
echo "ytdlp:"; ls -l /usr/libexec/pidash/bin/yt-dlp
echo "  drop-in:"; cat /usr/lib/systemd/system/pidash.service.d/30-ytdlp.conf
echo "  yt-dlp runs:"; /usr/libexec/pidash/bin/yt-dlp --version
# The INSTALLED file must be byte-identical to the SHA256-verified download (no brp-strip).
echo "  sha256 of the INSTALLED file == pin:"
echo "$(cat yt-dlp.sha256)  /usr/libexec/pidash/bin/yt-dlp" | sha256sum -c -
echo "  real mp3 conversion (lavfi sine -> libmp3lame, checked with ffprobe):"
/usr/libexec/pidash/bin/ffmpeg -hide_banner -nostdin -f lavfi -i "sine=frequency=440:duration=1" -c:a libmp3lame -q:a 5 /tmp/pidash-ff-test.mp3
codec=$(/usr/libexec/pidash/bin/ffprobe -hide_banner -v error -select_streams a:0 -show_entries stream=codec_name -of csv=p=0 /tmp/pidash-ff-test.mp3)
test "$codec" = "mp3"; echo "    -> valid mp3 (ffprobe: codec=$codec)"
rm -f /tmp/pidash-ff-test.mp3
echo "Pi-specific file only on the Pi (watchdog):"
if [ "$(uname -m)" = aarch64 ]; then test -f /usr/lib/systemd/system.conf.d/50-pidash-watchdog.conf
else test ! -e /usr/lib/systemd/system.conf.d/50-pidash-watchdog.conf; fi; echo OK
echo "drop-in sets no values:"
if grep -vE "^(#|$|\[Service\]$)" /etc/systemd/system/pidash.service.d/20-hosts.conf; then exit 1; fi
echo "units:"
{
  systemd-analyze verify --man=no /usr/lib/systemd/system/pidash*.{service,path,timer}
  XDG_RUNTIME_DIR=/tmp systemd-analyze verify --man=no --user /usr/lib/systemd/user/{geb-,pidash-,dirigera-}*.service
} 2>&1 | tee /tmp/units.log
# systemd only warns about a line it does not know and ignores it, also one of the sandbox.
if grep -E '/(pidash|geb-|dirigera-)[^ ]*:[0-9]+: ' /tmp/units.log; then exit 1; fi; echo OK
echo "mDNS entry:"; python3 -c "import xml.dom.minidom as m; m.parse(\"/etc/avahi/services/pidash.service\")"; echo OK
echo "pidash starts and responds:"
PIDASH_DB=/tmp/pidash-start/broker.db PIDASH_CONFIG=/tmp/pidash-start/pidash.toml \
  bash -c 'mkdir -p /tmp/pidash-start; cd /tmp/pidash-start; exec pidash' >/tmp/pidash-start.log 2>&1 &
for _ in $(seq 30); do curl -fsS http://127.0.0.1/healthz && break; sleep 1; done || true
curl -fsS -o /dev/null http://127.0.0.1/healthz || { cat /tmp/pidash-start.log; exit 1; }
kill %1; wait %1 || true
echo "login-reset under sudo runs as the user pidash and follows no link that this user placed:"
install -o pidash -g pidash -m 0600 /tmp/pidash-start/broker.db /var/lib/pidash/broker.db
setpriv --reuid=pidash --regid=pidash --init-groups ln -s /etc/made-by-root /var/lib/pidash/forget-hubs
# It reports an error, because the link cannot be the request to the helper.
if (cd / && pidash login-reset); then exit 1; fi
test ! -e /etc/made-by-root
test -z "$(find /var/lib/pidash -user root)"; echo OK
echo "every directory of the packages belongs to a package:"
rpm -qa 'pidash*' | xargs rpm -ql | grep '^/' | while read -r f; do
  while f="$(dirname "$f")"; [ "$f" != / ]; do echo "$f"; done
done | sort -u | { while read -r d; do rpm -qf "$d" >/dev/null || echo "nobody owns $d"; done; } >/tmp/unowned
cat /tmp/unowned; test ! -s /tmp/unowned; echo OK
echo "after the removal the user manager of pidash no longer starts at boot:"
test -e /var/lib/systemd/linger/pidash
dnf -q -y remove pidash >/dev/null
test ! -e /var/lib/systemd/linger/pidash; echo OK
echo "::endgroup::"

echo "::group::Collect artifacts"
mkdir -p /work/dist
cp $(find /root/rpmbuild/RPMS -name "*.rpm") /work/dist/
ls -l /work/dist
echo "::endgroup::"
