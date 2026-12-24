# Development

PiDash is one Rust program with a web interface of plain HTML, CSS and JavaScript. You can work on it on any Linux computer; a
Raspberry Pi is only needed to test audio and devices for real. Start with the [architecture overview](architecture/overview.md).

## Quick start

You need [rustup](https://rustup.rs). It installs the compiler version from `rust-toolchain.toml` by itself.

```sh
git clone https://github.com/lidolee/pidash.git
cd pidash
./scripts/dev.sh
```

Open <http://localhost:8080/>. The sign-in page shows the setup code there; alternatively run
`PORT=8080 ./target/debug/pidash setup-code`.

`dev.sh` builds without audio and reads the interface from `web/`: after a change to HTML, CSS or JavaScript, reload the page. Settings
are written to `pidash-dev.toml` in the folder for temporary files, the database to `data/broker.db`.

Without snapserver, a lamp hub or yt-dlp, the corresponding parts report that they are unavailable. Everything else works.

## Build

| Command | Result |
|---|---|
| `cargo build --no-default-features` | Without audio. No sound libraries needed |
| `cargo build --release` | With audio. Needs a C compiler, `pkg-config` and the ALSA headers (`alsa-lib-devel` or `libasound2-dev`) |

The oldest supported Rust version is `rust-version` in `Cargo.toml`. CI also builds with the Rust version of Enterprise Linux 10, because the
packages are built with it.

## Tests

Run these before a pull request:

```sh
cargo fmt --check
cargo clippy --no-default-features --all-targets -- -D warnings
cargo test --no-default-features
./scripts/check-js.sh
```

`check-js.sh` needs [Deno](https://deno.com) and Python 3. It lints all JavaScript and runs the tests of the interface, the extensions and the
relay page. If you change the audio engine, also run clippy and the tests without `--no-default-features`.

| Tests | What they check |
|---|---|
| In the modules of `src/` | Logic and API |
| `tests/layering.rs` | Which modules may use which |
| `tests/packaging_spec.rs` | The RPM spec against the files in the repository |
| `tests/snapshots/` | List of routes and shape of the answers. A difference means the API changed |
| `tests/web/` | Interface, with Deno |
| `tests/packaging/` | Scripts and services: `sh test-audio-conf.sh`, `sh test-snapclient-run.sh`, `bash test-update.sh`, `bash test-boot-access.sh`, `bash test-screen-policy.sh`, `python3 test-dirigera-daemon.py` |
| `tests/lighthouse/` | Speed, accessibility and best practices of the pages |

Lighthouse needs Node.js and Chrome:

```sh
npm ci --prefix tests/lighthouse --ignore-scripts
node tests/lighthouse/guard.mjs
```

CI (`.github/workflows/ci.yml`) runs all of them, plus shellcheck, actionlint and an audit of the dependencies.

## Conventions

- **The call to prayer comes first.** A new feature must not be able to delay or stop it.
- **No new runtime and no build step** for the interface.
- **Texts** go into both catalogs, see [i18n.md](i18n.md).
- **Look:** see the [design guide](design.md).
- **API:** within `/api/v1`, only add. See [Versioning](api.md#versioning).
- **Environment variables** are read in `src/env_config.rs` only, and documented in [configuration.md](configuration.md).
- **Database:** migrations in `src/db/migrations.rs` only add, so that an older version still starts after a rollback.

### Browser extensions

| Folder | Purpose |
|---|---|
| `extensions/youtube/` | Sends the current YouTube video to a playlist |
| `extensions/sunrise-tv/` | Shows Sunrise TV on the wall displays |

PiDash delivers the Sunrise TV extension in packed form. After a change, raise `version` in its `manifest.json` and run
`scripts/pack-extension-tv.sh`.

## Packages

The packages are built from `packaging/rpm/pidash.spec` in a container with AlmaLinux 10, for the architecture of the computer you
build on. These are the steps of `.github/workflows/rpm-build.yml`; the result is in `dist/`:

```sh
export V="$(bash .github/scripts/check-version.sh)"
bash .github/scripts/rpm-sources.sh "$V"
bash .github/scripts/el10.sh run -e V -- bash /work/.github/scripts/pidash-rpm-build.sh
```

The scripts use Docker. For podman see the start of `.github/scripts/el10.sh`. The source archive contains committed changes only.

| Package | Content |
|---|---|
| `pidash` | Program, services, audio setup |
| `pidash-ffmpeg` | ffmpeg for radio, loudness and downloads. Required by `pidash`, so that radio works without YouTube and without EPEL |
| `pidash-release` | Package source and signing keys. Required by `pidash` |
| `pidash-ytdlp` | yt-dlp and ffprobe for YouTube, Live TV and Mecca. Installed by default, but not required |
| `pidash-youtube` | No files; requires `pidash-ytdlp` |
| `pidash-lights`, `pidash-sounds`, `pidash-screen` | [Optional](install.md#existing-almalinux-or-rocky-linux-10) |

If a file moves from one package to another, the new package needs `Conflicts: OLD_PACKAGE < VERSION`. Otherwise the way back to the previous
version fails. `check-file-moves.sh` compares each release with the one before.

`tests/packaging/test-repo.sh` plays a device from the installation on: signed packages, update, a broken version, a change of the
signing key, GitHub not reachable. It needs podman and takes several minutes; `test-repo.sh fresh` runs one part only (names in `repo/device.sh`).

Without the files in `packaging/keys/`, a build uses throwaway keys.

Snapcast has its own spec in `packaging/rpm/snapcast/` and its own workflow, `snapcast-rpm.yml`.

The image for Raspberry Pi is built from the finished packages: [Building the image](install.md#building-the-image).

## Documentation

These pages are written in `docs/` and built with [mdBook](https://rust-lang.github.io/mdBook/). A new page needs a line in
`docs/site/SUMMARY.md`. To see the result:

```sh
.github/scripts/build-docs.sh /tmp/pidash-docs
python3 -m http.server -d /tmp/pidash-docs
```

## Releases

A tag `v<version>` starts the release. See [release.md](release.md).
