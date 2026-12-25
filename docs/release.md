# Releases

A tag `vX.Y.Z` makes a release. `.github/workflows/release.yml` tests, builds and signs everything, publishes it on GitHub and updates the
project page. The first part of this page is done once, the second for each version.

## Where things are

| What | Where |
|---|---|
| Packages, image with the list of its packages (`pidash-pi-X.Y.Z.packages.txt`), source code of ffmpeg and yt-dlp, `SHA256SUMS` | Release on GitHub |
| Metadata of the package source | `https://lidolee.github.io/pidash/el10/` |
| List for Raspberry Pi Imager | `https://lidolee.github.io/pidash/os_list.json` |
| Public signing keys | `packaging/keys/`, on devices in `/etc/pki/rpm-gpg/` |
| Private signing keys | With the owner. The one in use also as a secret of the environment `signing` |

The package source lists the new version and the three before it. The packages themselves stay in their releases, so **do not delete a release
that is still listed**.

## Once

### Signing keys

There are always two: the one in use and the next one. Devices know both, so the key can be changed without touching them.

Create them on your own computer, not on a server, and choose a long passphrase for each:

```sh
export GNUPGHOME="$HOME/pidash-keys"
mkdir -m 700 "$GNUPGHOME"
gpg --quick-gen-key "PiDash packages 1" rsa4096 sign never
gpg --quick-gen-key "PiDash packages 2" rsa4096 sign never
```

Put the public halves into the repository, check them and commit:

```sh
gpg --armor --export "PiDash packages 1" > packaging/keys/RPM-GPG-KEY-pidash
gpg --armor --export "PiDash packages 2" > packaging/keys/RPM-GPG-KEY-pidash-next
bash .github/scripts/signing-keys.sh check
```

The check prints both fingerprints and fails until they are in the table of [install.md](install.md#signing-keys), without spaces, the
key in use first. Users compare them with what dnf shows. Do the same after every change of key.

Keep a copy of the folder `pidash-keys` and both passphrases in two safe places that are not online. If both keys are lost, every device needs
a new `pidash-release` by hand.

### Settings on GitHub

Everything a device trusts is made by this repository's workflows, so a release is as trustworthy as the account that can change them.
Sign in to GitHub with a security key or passkey as the second factor, not with text messages, and keep the recovery codes offline.

In the settings of the repository:

1. **Environments → New environment** `signing`:
   - **Required reviewers:** yourself. Each signature then waits for your approval. If a second maintainer joins, also turn on
     **Prevent self-review**.
   - **Deployment branches and tags → Selected:** add the tag rule `v*`.
   - Add the two secrets, best from the terminal, where the key never appears on the screen:

     ```sh
     gpg --armor --export-secret-keys "PiDash packages 1" | gh secret set PIDASH_SIGNING_KEY --env signing --repo lidolee/pidash
     gh secret set PIDASH_SIGNING_PASSPHRASE --env signing --repo lidolee/pidash
     ```

     The key must be protected by the passphrase. The second key does not belong on GitHub yet.
2. **Pages → Source:** GitHub Actions.
3. **General → Releases → Enable release immutability.** Published files can then no longer be changed.
4. **Rules → Rulesets:**
   - for the tags `v*`: restrict creations, updates and deletions to yourself,
   - for the branch `master`: require a pull request and the status check `CI OK`.
5. **Actions → General → Workflow permissions:** read only.
6. **Security → Private vulnerability reporting:** on. [SECURITY.md](../SECURITY.md) refers to it.

Then start the workflow **Project page** by hand. It publishes the documentation; the package source follows with the first release.

### Rehearsal

Start the workflow **Release** by hand on `master`. It builds and checks everything including the image, but signs and publishes nothing.
The image is available as an artifact of the run: write it to a card and try it on a real device. Its packages are not
signed and it has no list of versions to start from (`/var/lib/pidash-update/revision`); the step **Build** says so in a
line that starts with `image.sh: REHEARSAL`. In a release the same step stops if that list cannot be written. Both runs
print every package of the image with its version, since the updates of AlmaLinux are those of the day of the build.

## For each version

1. Set the version in `Cargo.toml`, `Cargo.lock` and `packaging/rpm/pidash.spec`. `.github/scripts/check-version.sh` compares them.
2. In `CHANGELOG.md`, turn the heading `## Unreleased` into the version, for example `## 1.2.3`, and check that the section names everything
   an owner notices since the last release (`git log v1.2.2..`). Add the same in short to the `%changelog` of the spec. No script looks at
   these texts. The next change that owners notice starts a new section `## Unreleased` at the top.
3. Merge into `master` and wait for `CI OK`.
4. Tag this commit:

   ```sh
   git tag -a v1.2.3 -m "PiDash 1.2.3"
   git push origin v1.2.3
   ```

5. Approve the job **Sign packages and metadata** when GitHub asks.
6. When the workflow is finished, look at the release and at an update on your own device.

### If something fails

| Situation | What to do |
|---|---|
| A job failed before **GitHub release** | Nothing is public. Repeat the failed jobs, or delete the tag, fix the cause and tag again |
| A job says that an artifact "is not what its job uploaded" | Between two jobs something replaced the files that were about to be signed or published. Do not repeat the job. Find out which job of the run did it, delete the tag and start again when that is clear |
| **GitHub release** failed | Repeat it. A draft that was left over is replaced |
| The release is published, but broken | It cannot be changed. Publish a fixed version with a higher number. Devices that notice the fault return to the old version by themselves |
| **Update the project page** failed | Start **Project page** by hand |
| A device reports a bad signature shortly after a release | The cache of GitHub Pages can hold an old file for some minutes. Check again later |
| A device reports that the list of versions is older than the one before | The project page offers metadata that are older than what the device has seen. Right after a release this is the cache of GitHub Pages. If it stays, compare `<revision>` in `https://lidolee.github.io/pidash/el10/aarch64/repodata/repomd.xml` with `/var/lib/pidash-update/revision` on the device: the page must never go back. **Project page** refuses to publish an older list |

### Checking a download

```sh
gh attestation verify pidash-pi-1.2.3.img.xz --repo lidolee/pidash   # built by this repository
gh attestation verify pidash-release-1.2.3-1.el10.noarch.rpm --repo lidolee/pidash
sha256sum --check --ignore-missing SHA256SUMS
```

## Changing the signing key

Do this every few years, or at once if the key could be in the wrong hands.

1. Create a third key, as above.
2. In `packaging/keys/`, move the key in use to `retired/` (any file name), the key `-next` becomes the one in use, and the third becomes
   `-next`. If the old key could be in the wrong hands, delete it instead: the releases signed with it then disappear from the package
   source, and a device that still runs one of them cannot save it for a rollback before its next update.
3. Replace both secrets of the environment `signing` with the key that is now in use.
4. Release a version.

Devices that have had any version with the second key accept the change without a question. Older ones need the new
`pidash-release` once: `sudo dnf install https://lidolee.github.io/pidash/pidash-release.rpm`.

### What happens to the old key

A device stops trusting the old key when it has the release from step 4, at its next check for updates (at the latest the one right after
installing that release). rpm and dnf never forget a key by themselves, so `/usr/libexec/pidash/pidash-update.sh` removes it: from the
database of rpm every key that is named `PiDash …` or was in the key files before and is in neither of the two files now, and the copies dnf
keeps for the package source (`/var/cache/dnf/pidash-*/pubring`). `journalctl -u pidash-update` shows
`signing keys: removed the retired key …`.

Until a device has that release, it still accepts the old key. If the old key could be in the wrong hands, **release at once** and tell
users to update. A device that cannot wait, or that does not use the update from the web interface, is cleaned by hand:

```sh
rpm -qa 'gpg-pubkey*' --qf '%{NAME}-%{VERSION}-%{RELEASE}  %{SUMMARY}\n'   # the imported keys
sudo rpm -e gpg-pubkey-XXXXXXXX-XXXXXXXX                                   # the line of the old PiDash key
sudo rm -rf /var/cache/dnf/pidash-*/pubring                                # dnf reads the two key files again
sudo dnf install https://lidolee.github.io/pidash/pidash-release.rpm       # the key files without the old key
```

A package source written by hand (`gpgkey=` pointing elsewhere) is the owner's business: dnf imports what that line names.

## Forks

A fork that only changes code needs none of this: its pull requests and its CI work as they are. A fork that releases for
itself has its own package source, project page and signing keys, and must replace the address of this project wherever it
is written down. `OWNER/REPO` stands for the fork on GitHub; `grep -rn lidolee .` finds every place.

The workflows take owner and name from GitHub (`github.repository`), so `.github/workflows/` needs no change.

- [ ] **Signing keys.** Create your own two keys and replace the files in `packaging/keys/` ([Signing keys](#signing-keys)).
      The keys here belong to this project: nobody else can sign with them.
- [ ] **Fingerprints.** Replace both in the table of `docs/install.md`; `bash .github/scripts/signing-keys.sh check` prints
      them and fails until they match.
- [ ] **Package source of the devices.** `packaging/rpm/pidash.repo`: `baseurl=https://OWNER.github.io/REPO/el10/$basearch/`.
      The test `tests/packaging_spec.rs` holds the same line.
- [ ] **Address of the releases** when the metadata are built outside the workflow: the default of `PIDASH_RELEASES` in
      `.github/scripts/repo-metadata.sh`.
- [ ] **Package and program.** `URL:` in `packaging/rpm/pidash.spec`, `repository` in `Cargo.toml`, and `Documentation=` in
      `packaging/systemd/system/pidash.service`, `pidash-boot-access.service`, `pidash-wifi.service`,
      `pidash-speaker.service` and `pidash-plugins.service`.
- [ ] **Test of updates.** It plays GitHub under the real names: `tests/packaging/test-repo.sh` (`--add-host`),
      `tests/packaging/repo/device.sh` (two addresses), `tests/packaging/repo/github.py` (path and host) and
      `tests/packaging/repo/build.sh` (names in the certificate).
- [ ] **Test of the image.** `tests/packaging/test-image-setup.sh` looks for the address in `packaging/image/README.txt`.
- [ ] **Documentation pages.** `repo=` in `.github/scripts/build-docs.sh`; `git-repository-url` in `docs/site/book.toml`, and
      `site-url` there if the repository is not called `pidash`.
- [ ] **Texts.** The addresses and `--repo lidolee/pidash` in `README.md` (also the badges), `CONTRIBUTING.md`, `SECURITY.md`,
      `docs/install.md`, `docs/development.md`, `packaging/image/README.txt` and this page, the link to the guide in
      `web/login.html`, and the links in
      `.github/ISSUE_TEMPLATE/config.yml` and `bug.yml`. Reports about conduct go to the address in
      `.github/CODE_OF_CONDUCT.md`.
- [ ] **Relay page.** `PAGE` in `src/relay.rs` names the copy of `relay/` that this project's maintainer runs. Upload your own
      copy and enter its address there and in `SECURITY.md` and `docs/google-calendar.md`, or say that you rely on this one.
- [ ] **GitHub.** The settings under [Settings on GitHub](#settings-on-github), then the [rehearsal](#rehearsal).

Devices follow the package source they were installed from. A device set up from this project does not move to a fork
by itself: it needs the fork's `pidash-release` package, whose keys it does not know yet, installed by hand.

## Programs of others

- **ffmpeg and yt-dlp** are included as finished files of their projects, under the GPL version 3 or later. The versions are in
  `packaging/rpm/pidash.spec`, the checksums in `.github/scripts/third-party-tools.sh`. Each release carries the source code of both, and
  the build scripts of ffmpeg, which name the exact version of every library in it.
- When changing the version of ffmpeg, also enter the full commit in
  `.github/scripts/third-party-sources.sh`.
- **Snapcast** is built from `packaging/rpm/snapcast/`. Every release carries it; it is built only when its version or release number
  changes.
