#!/bin/bash
# Test for the parts of packaging/image/setup.sh and image.sh that can run without an image:
# /boot only for root (the partition is FAT, has no owners, and holds user-data with the Wi-Fi
# password), kernel and initramfs on /boot after the update of the system, no account with a
# password, nothing left from the making of the AlmaLinux image, the list of versions a new
# device starts from, and the note on the small partition.
#
#   bash tests/packaging/test-image-setup.sh        # exit 0 = all passed
set -u
cd "$(dirname "$0")/../.." || exit 1
T=$(mktemp -d) || exit 1
trap 'rm -rf "${T:?}"' EXIT
FAIL=0
# <directory>: the names in it
names() { find "$1" -mindepth 1 -maxdepth 1 -printf '%f\n' | LC_ALL=C sort | tr '\n' ' '; }
check() { if [ "$2" = "$3" ]; then echo "ok   - $1"; else echo "FAIL - $1 (expected '$2', got '$3')"; FAIL=1; fi; }
# The lines between the two marks, with the file of the test.
sed -n '/^# >>> boot-private/,/^# <<< boot-private/p' packaging/image/setup.sh >"$T/part.sh"
run() { PIDASH_FSTAB=$T/fstab bash -euo pipefail "$T/part.sh" 2>/dev/null; echo $?; }
boot() { awk '$2 == "/boot" { print $4 }' "$T/fstab"; }

printf '%s\n' 'UUID=1 / ext4 defaults,noatime 0 0' 'UUID=2 /boot vfat defaults,noatime 0 0' >"$T/fstab"
check "the part exists" yes "$([ -s "$T/part.sh" ] && echo yes)"
check "/boot: only root" "0 defaults,noatime,umask=0077" "$(run) $(boot)"
check "the other lines stay" "UUID=1 / ext4 defaults,noatime 0 0" "$(head -n1 "$T/fstab")"
check "twice changes nothing" "0 defaults,noatime,umask=0077" "$(run) $(boot)"
printf '%s\n' 'UUID=2 /boot vfat defaults,umask=0022 0 0' >"$T/fstab"
check "an open umask is replaced" "0 defaults,umask=0077" "$(run) $(boot)"
printf '%s\n' 'UUID=1 / ext4 defaults 0 0' >"$T/fstab"
check "no FAT /boot: the build stops instead of leaving it open" 1 "$(run)"

# After the update of the system, the files the firmware starts must be those of the newest
# kernel. Its package copies them in a scriptlet, and dnf goes on when a scriptlet fails.
sed -n '/^# >>> boot-kernel/,/^# <<< boot-kernel/p' packaging/image/setup.sh >"$T/kernel.sh"
check "the part for the kernel exists" yes "$([ -s "$T/kernel.sh" ] && echo yes)"
sed -n '/^# >>> boot-before/,/^# <<< boot-before/p' packaging/image/setup.sh >"$T/first.sh"
check "the part before the update exists" yes "$([ -s "$T/first.sh" ] && echo yes)"
# lsinitrd of dracut, which the machine of the test may not have: here an initramfs is the text
# that lsinitrd prints for it, and one that cannot be unpacked says so.
mkdir "$T/bin"
# shellcheck disable=SC2016  # the text of the script
printf '%s\n' '#!/bin/sh' 'grep -q "^cannot be unpacked" "$1" && exit 6' 'cat "$1"' >"$T/bin/lsinitrd"
chmod +x "$T/bin/lsinitrd"
kernel() { PATH=$T/bin:$PATH PIDASH_BOOT=$T/boot PIDASH_MODULES=$T/modules PIDASH_BEFORE=$T/before bash -euo pipefail "$T/kernel.sh" >/dev/null 2>"$T/err"; echo $?; }
before() { PATH=$T/bin:$PATH PIDASH_BOOT=$T/boot PIDASH_BEFORE=$T/before bash -euo pipefail "$T/first.sh" >/dev/null 2>&1; echo $?; }
# What the kernel of AlmaLinux for the Pi has built in (its modules.builtin, 6.12.115): all that
# finds the card, an SSD on USB or NVMe and the file system on it.
builtin="mmc/core/mmc_block mmc/host/sdhci-brcmstb mmc/host/sdhci-iproc nvme/host/nvme
    pci/controller/pcie-brcmstb mfd/rp1 usb/dwc3/dwc3 usb/host/xhci-plat-hcd usb/host/xhci-pci
    usb/storage/usb-storage usb/storage/uas scsi/sd_mod"
initramfs() { # <version> [module]...: what lsinitrd prints for the one dracut builds
    local m
    printf '%s\n' "Image: initramfs: 34M" ==== "Version: dracut-107-11.el10" "" "Arguments:  --no-hostonly" "" \
        "dracut modules:" bash systemd udev-rules rootfs-block kernel-modules base ==== \
        "lrwxrwxrwx   1 root     root           23 Nov 17 02:00 init -> usr/lib/systemd/systemd" \
        "-rw-r--r--   1 root     root        29337 Nov 17 02:00 usr/lib/modules/$1/modules.dep"
    for m in "${@:2}" drivers/hwmon/rp1-adc drivers/mmc/host/sdhci-of-dwcmshc fs/squashfs/squashfs lib/crc16; do
        echo "-rw-r--r--   1 root     root         9000 Nov 17 02:00 usr/lib/modules/$1/kernel/$m.ko.xz"
    done
    echo ====
}
bootfiles() { # <version>: /boot as the package of this kernel leaves it, after the image had the same
    local m
    rm -rf "${T:?}/boot" "${T:?}/modules" "$T"/before*; mkdir -p "$T/boot" "$T/modules/$1"
    echo "kernel/fs/ext4/ext4.ko" >"$T/modules/$1/modules.builtin"
    for m in $builtin; do echo "kernel/drivers/$m.ko" >>"$T/modules/$1/modules.builtin"; done
    echo "kernel $1" >"$T/boot/kernel-$1.img"; cp "$T/boot/kernel-$1.img" "$T/boot/kernel8.img"
    initramfs "$1" >"$T/boot/initramfs-$1.img"; cp "$T/boot/initramfs-$1.img" "$T/boot/initramfs8"
    before >/dev/null
    echo "inc $1" >"$T/boot/config-kernel-$1.inc"; cp "$T/boot/config-kernel-$1.inc" "$T/boot/config-kernel.inc"
    echo 'auto_initramfs=1' >"$T/boot/config.txt"
    echo 'console=tty1 root=PARTUUID=1 rootwait' >"$T/boot/cmdline.txt"
}
new=6.12.120-20261201.v8.1.el10
bootfiles "$new"
check "kernel: everything belongs to the installed one" 0 "$(kernel)"
echo 'initramfs 6.12.115-20261103.v8.1.el10' >"$T/boot/initramfs8"
check "kernel: an initramfs of the old one stops the build" 1 "$(kernel)"
bootfiles "$new"; echo old >"$T/boot/kernel8.img"
check "kernel: kernel8.img of the old one stops the build" 1 "$(kernel)"
bootfiles "$new"; rm "$T/boot/initramfs-$new.img"
check "kernel: no initramfs was made" 1 "$(kernel)"
bootfiles "$new"; : >"$T/boot/initramfs8"; : >"$T/boot/initramfs-$new.img"
check "kernel: an empty initramfs" 1 "$(kernel)"
bootfiles "$new"; rm -r "$T/modules/$new"
check "kernel: no modules for it" 1 "$(kernel)"
bootfiles "$new"; echo other >"$T/boot/config-kernel.inc"
check "kernel: config-kernel.inc of another one" 1 "$(kernel)"
bootfiles "$new"; rm "$T/boot/cmdline.txt"
check "kernel: no cmdline.txt" 1 "$(kernel)"
bootfiles "$new"; echo 'console=tty1' >"$T/boot/cmdline.txt"
check "kernel: cmdline.txt names no root" 1 "$(kernel)"
bootfiles "$new"; rm "$T/boot/config.txt"
check "kernel: no config.txt" 1 "$(kernel)"
# Two installed: the firmware must get the newer one, 6.12.120 and not 6.12.9.
bootfiles "$new"; mkdir "$T/modules/6.12.9-1.el10"
for f in kernel-6.12.9-1.el10.img initramfs-6.12.9-1.el10.img config-kernel-6.12.9-1.el10.inc; do echo old >"$T/boot/$f"; done
check "kernel: of two, the newer one counts" 0 "$(kernel)"
cp "$T/boot/kernel-6.12.9-1.el10.img" "$T/boot/kernel8.img"
check "kernel: of two, the older one in kernel8.img stops the build" 1 "$(kernel)"
bootfiles "$new"; rm "$T/boot/kernel-$new.img"
check "kernel: none at all" 1 "$(kernel)"

# The package of the kernel builds the initramfs with dracut while the image is being made, on
# another machine than the one it will start. One that lacks what finds the root file system
# has the right name and starts nowhere.
replace() { initramfs "$@" >"$T/boot/initramfs-$new.img"; cp "$T/boot/initramfs-$new.img" "$T/boot/initramfs8"; }
bootfiles "$new"
check "before the update: what the initramfs of the image holds is kept" "$(stat -c %s "$T/boot/initramfs8") 4" \
    "$(cat "$T/before.size") $(grep -c '\.ko' "$T/before")"
echo 'cannot be unpacked' >"$T/boot/initramfs8"
check "before the update: an initramfs that cannot be read stops the build" 1 "$(before)"
bootfiles "$new"; rm "$T/boot/initramfs8"
check "before the update: no initramfs8 stops the build" 1 "$(before)"
bootfiles "$new"; rm "$T/before"
check "initramfs: nothing kept from before the update stops the build" 1 "$(kernel)"
bootfiles "$new"; echo 'cannot be unpacked' >"$T/boot/initramfs-$new.img"; cp "$T/boot/initramfs-$new.img" "$T/boot/initramfs8"
check "initramfs: one that cannot be unpacked" "1 1" "$(kernel) $(grep -c 'cannot be read' "$T/err")"
bootfiles "$new"; replace 6.12.115-20261103.v8.1.el10
check "initramfs: built for another kernel" "1 1" "$(kernel) $(grep -c "no modules of kernel $new" "$T/err")"
bootfiles "$new"; sed -i '/^rootfs-block$/d' "$T/boot/initramfs-$new.img"; cp "$T/boot/initramfs-$new.img" "$T/boot/initramfs8"
check "initramfs: without the part of dracut that mounts the root" "1 1" "$(kernel) $(grep -c 'rootfs-block' "$T/err")"
# A driver the kernel has built in is in no initramfs; one that is a module must be in it.
for m in nvme mmc_block sdhci-brcmstb usb-storage uas sd_mod ext4; do
    bootfiles "$new"; sed -i "/\/$m\.ko\$/d" "$T/modules/$new/modules.builtin"
    check "initramfs: $m neither built in nor in it" "1 1" "$(kernel) $(grep -c "no driver ${m//-/_}" "$T/err")"
done
bootfiles "$new"; sed -i '/\/nvme\.ko$/d; /\/usb-storage\.ko$/d' "$T/modules/$new/modules.builtin"
replace "$new" drivers/nvme/host/nvme drivers/usb/storage/usb_storage
check "initramfs: a driver that is a module and in it is fine" 0 "$(kernel)"
bootfiles "$new"; rm "$T/modules/$new/modules.builtin"
check "initramfs: a kernel that does not say what it has built in" 1 "$(kernel)"
bootfiles "$new"; echo $(($(stat -c %s "$T/boot/initramfs8") * 2 + 1)) >"$T/before.size"
check "initramfs: less than half the size of the one before" "1 1" "$(kernel) $(grep -c 'bytes' "$T/err")"
bootfiles "$new"; echo $(($(stat -c %s "$T/boot/initramfs8") * 2)) >"$T/before.size"
check "initramfs: half the size is enough" 0 "$(kernel)"
bootfiles "$new"; initramfs "$new" a/a1 a/a2 a/a3 a/a4 a/a5 >"$T/before"
check "initramfs: less than half the modules of the one before" "1 1" "$(kernel) $(grep -c '4 kernel modules' "$T/err")"
bootfiles "$new"; initramfs "$new" a/a1 a/a2 a/a3 a/a4 >"$T/before"
check "initramfs: half the modules are enough" 0 "$(kernel)"
bootfiles "$new"; replace "$new" a/a1 a/a2 a/a3
check "initramfs: a larger one is fine" 0 "$(kernel)"

# Nobody has a password. The AlmaLinux image locks root, but with the hash of a password that
# everybody knows behind the lock, and once more in the copy that useradd leaves.
sed -n '/^# >>> no-password/,/^# <<< no-password/p' packaging/image/setup.sh >"$T/pw.sh"
check "the part for the accounts exists" yes "$([ -s "$T/pw.sh" ] && echo yes)"
pw() { PIDASH_ETC=$T/etc bash -euo pipefail "$T/pw.sh" 2>/dev/null; echo $?; }
accounts() { # <field of root in shadow>: /etc as the build leaves it before this part
    rm -rf "${T:?}/etc"; mkdir "$T/etc"
    printf '%s\n' 'root:x:0:0:Super User:/root:/bin/bash' 'bin:x:1:1:bin:/bin:/usr/sbin/nologin' 'pidash:x:990:990::/var/lib/pidash:/sbin/nologin' >"$T/etc/passwd"
    printf '%s\n' "root:$1::0:99999:7:::" 'bin:*:20244:0:99999:7:::' 'pidash:!:20446::::::' >"$T/etc/shadow"
    printf '%s\n' "root:$1::0:99999:7:::" 'bin:*:20244:0:99999:7:::' >"$T/etc/shadow-"
    echo 'root:x:0:' >"$T/etc/group"; echo 'root:::' >"$T/etc/gshadow"
    for f in passwd group gshadow; do cp "$T/etc/$f" "$T/etc/$f-"; done
    chmod 600 "$T/etc/shadow"
}
# shellcheck disable=SC2016  # a hash, not a variable
hash='!$y$j9T$ylhZvkpUJzPCBk0fFBQb6.$qFU3lkzyN5ANuSiclmuPdkoj5xJ0818ur0yPQy0xcp5'
accounts "$hash"
check "root: nothing behind the lock" "0 root:*::0:99999:7:::" "$(pw) $(head -n1 "$T/etc/shadow")"
check "root: the other accounts stay" 'bin:*:20244:0:99999:7::: pidash:!:20446::::::' "$(sed -n '2,3p' "$T/etc/shadow" | tr '\n' ' ' | sed 's/ $//')"
check "root: the file keeps its mode" 600 "$(stat -c %a "$T/etc/shadow")"
check "root: no copy with the old hash stays" "" "$(find "$T/etc" -name '*-')"
check "root: the files themselves stay" "group gshadow passwd shadow " "$(names "$T/etc")"
check "root: no hash anywhere" "" "$(grep -rl 'y.j9T' "$T/etc")"
check "root: twice changes nothing" "0 root:*::0:99999:7:::" "$(pw) $(head -n1 "$T/etc/shadow")"
accounts "${hash#!}"
check "root: an open password goes too" "0 root:*::0:99999:7:::" "$(pw) $(head -n1 "$T/etc/shadow")"
accounts '!'; echo "guest:${hash#!}:20446::::::" >>"$T/etc/shadow"
check "another account with a password stops the build" 1 "$(pw)"
accounts '!'; echo 'guest::20446::::::' >>"$T/etc/shadow"
check "an account that needs no password stops the build" 1 "$(pw)"
accounts '!'; echo 'guest::1000:1000::/home/guest:/bin/bash' >>"$T/etc/passwd"
check "an account without a password in passwd stops the build" 1 "$(pw)"
accounts '!'; sed -i '/^root:/d' "$T/etc/shadow"
check "no root in shadow stops the build" 1 "$(pw)"

# What the making of the AlmaLinux image left behind.
sed -n '/^# >>> leftovers/,/^# <<< leftovers/p' packaging/image/setup.sh >"$T/left.sh"
check "the part for the leftovers exists" yes "$([ -s "$T/left.sh" ] && echo yes)"
rm -rf "${T:?}/root"; mkdir -p "$T/root/root/.ssh" "$T/root/var/lib/dnf"
touch "$T/root/root/anaconda-ks.cfg" "$T/root/root/original-ks.cfg" "$T/root/root/.bashrc" "$T/root/var/lib/dnf/history.sqlite"
check "leftovers: the answers of the installer go" "0 .bashrc .ssh " "$(PIDASH_ROOT=$T/root bash -euo pipefail "$T/left.sh" 2>/dev/null; echo $?) $(names "$T/root/root")"
# dnf keeps there why a package is installed; without it, it never removes one that nothing needs any more.
check "leftovers: what dnf knows about the packages stays" yes "$([ -e "$T/root/var/lib/dnf/history.sqlite" ] && echo yes)"
check "leftovers: twice is fine" 0 "$(PIDASH_ROOT=$T/root bash -euo pipefail "$T/left.sh" 2>/dev/null; echo $?)"

# Order in setup.sh: the system is updated before PiDash is installed; and the accounts are
# looked at after the last package, because useradd in a package writes the copies again.
line() { local n; n=$(grep -n -m1 -- "$1" packaging/image/setup.sh | cut -d: -f1); echo "${n:-0}"; }
last() { local n; n=$(grep -n -- "$1" packaging/image/setup.sh | tail -n1 | cut -d: -f1); echo "${n:-0}"; }
check "setup.sh updates the system" yes "$([ "$(line '^dnf -y upgrade')" -gt 0 ] && echo yes)"
check "the update comes before PiDash" yes "$([ "$(line '^dnf -y upgrade')" -lt "$(line 'pidash-\[0-9\]')" ] && echo yes)"
check "the initramfs of the image is looked at before the update" yes "$([ "$(line '^# <<< boot-before')" -gt 0 ] && [ "$(line '^# <<< boot-before')" -lt "$(line '^dnf -y upgrade')" ] && echo yes)"
check "the kernel is checked after the update" yes "$([ "$(line '^# >>> boot-kernel')" -gt "$(line '^dnf -y upgrade')" ] && echo yes)"
check "the accounts come after the last package" yes "$([ "$(line '^# >>> no-password')" -gt "$(last '^dnf -y .*\(install\|upgrade\)')" ] && echo yes)"
check "nothing writes to the card every hour" yes "$(grep -q '^systemctl disable .*dnf-makecache.timer' packaging/image/setup.sh && echo yes)"
check "the firewall is closed for cockpit" yes "$(grep -q '^firewall-offline-cmd .*--remove-service=cockpit' packaging/image/setup.sh && echo yes)"

# The note on the small partition is ours, not the one of AlmaLinux with its user name.
readme=packaging/image/README.txt
check "README.txt for the small partition exists" yes "$([ -s "$readme" ] && echo yes)"
check "README.txt names no account of AlmaLinux" "" "$(grep -i -o 'almalinux' "$readme" 2>/dev/null | head -n1)"
for word in authorized_keys reset-login user-data pidash-access.txt 'root@pidash.local' 'https://lidolee.github.io/pidash/install.html'; do
    check "README.txt names $word" yes "$(grep -q -F -- "$word" "$readme" 2>/dev/null && echo yes)"
done
check "README.txt fits a simple editor: ASCII, short lines" "" "$(LC_ALL=C grep -n -E '[^ -~]|.{81}' "$readme" 2>/dev/null | head -n1)"
# shellcheck disable=SC2016  # the text of image.sh
check "image.sh replaces the README.txt of AlmaLinux" yes "$(grep -q -F 'cp "$here/README.txt" "$m/boot/README.txt"' packaging/image/image.sh && echo yes)"

# A new device refuses lists of versions older than the one of its release (pidash-update.sh
# compares with /var/lib/pidash-update/revision). The packages of a release are signed and its
# list lies next to them; a rehearsal has neither.
sed -n '/^# >>> first-revision/,/^# <<< first-revision/p' packaging/image/image.sh >"$T/rev.sh"
check "the part of image.sh exists" yes "$([ -s "$T/rev.sh" ] && echo yes)"
release() { # <content of repomd.xml>: the files of a release, with the signed package source
    rm -rf "${T:?}/rpms" "${T:?}/root" "${T:?}/el10"; mkdir -p "$T/rpms" "$T/root" "$T/el10/aarch64/repodata"
    printf '%s\n' "$1" >"$T/el10/aarch64/repodata/repomd.xml"
    tar czf "$T/rpms/pidash-repository.tar.gz" -C "$T" el10
}
# <signed|unsigned>: what rpm says about the installed package pidash
seed() { rpms=$T/rpms m=$T/root signed=$1 bash -euo pipefail "$T/rev.sh" >"$T/out" 2>"$T/err"; echo $?; }
seeded() { cat "$T/root/var/lib/pidash-update/revision" 2>/dev/null; }
release '<repomd><revision>1766600000</revision></repomd>'
check "release: the device starts from the list of its release" "0 1766600000 644" "$(seed signed) $(seeded) $(stat -c %a "$T/root/var/lib/pidash-update/revision")"
check "release: the log says so" 1 "$(grep -c 'starts from the list of versions 1766600000' "$T/out")"
# shellcheck disable=SC2016  # the command substitution is the hostile content
release '<repomd><revision>$(touch x)</revision></repomd>'
check "a list without a number: the build stops" "1 " "$(seed signed) $(seeded)"
check "a list without a number: also in a rehearsal" "1 " "$(seed unsigned) $(seeded)"
release '<repomd/>'; rm "$T/rpms/pidash-repository.tar.gz"
check "release without its list: the build stops" "1 " "$(seed signed) $(seeded)"
check "release without its list: the error names the file" 1 "$(grep -c 'pidash-repository.tar.gz' "$T/err")"
check "rehearsal without a signed list: nothing is set" "0 " "$(seed unsigned) $(seeded)"
check "rehearsal: the log says that it is one and what is missing" 1 "$(grep -c 'REHEARSAL.*not signed.*revision' "$T/out")"
check "neither signed nor unsigned: the build stops" 1 "$(seed '')"
release '<repomd><revision>1766600000</revision></repomd>'
check "rehearsal with a list: it is used" "0 1766600000" "$(seed unsigned) $(seeded)"
release '<repomd><revision>1766600000</revision></repomd>'; mkdir -p "$T/root/var/lib/pidash-update/revision"
check "release: a list that cannot be written stops the build" 1 "$(seed signed)"

# The list of the packages in the image is written next to it (docs/install.md): the release
# must carry it, with a checksum and the proof of where it was built like the image itself.
wf=.github/workflows/release.yml
# <name of a step's key> <text>: the lines of the block that follow the key, up to the next step
block() { awk -v key="$1" '$0 ~ key { on = 1; next } on && /^      - / { on = 0 } on' "$wf"; }
# shellcheck disable=SC2016  # the text of image.sh
check "image.sh writes the list of packages next to the image" yes "$(grep -q -F 'cp "$m/tmp/packages.txt" "${out%.img}.packages.txt"' packaging/image/image.sh && echo yes)"
check "release: the list of packages is in the artifact of the image" 1 "$(block 'name: image$' | grep -c -x ' *pidash-pi-\*\.packages\.txt')"
# shellcheck disable=SC2016  # the text of the workflow
check "release: the build stops without the list" yes "$(grep -q -F '[ -s "pidash-pi-$V.packages.txt" ]' "$wf" && echo yes)"
check "release: the list is attested" 1 "$(block 'subject-path:' | grep -c -x ' *dist/\*\.packages\.txt')"
check "release: every file of the release has a checksum" yes "$(grep -q -x ' *sha256sum -- \* >\.\./SHA256SUMS' "$wf" && echo yes)"
# shellcheck disable=SC2016  # the text of the workflow
check "release: every file is attached" yes "$(grep -q -x ' *gh release upload "\$tag" dist/\*' "$wf" && echo yes)"
exit $FAIL
