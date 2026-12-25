# Contributing to PiDash

Thank you for helping. Bug reports, translations, documentation and code are all welcome.

## Reporting a bug

Open an [issue](https://github.com/lidolee/pidash/issues/new/choose). The form asks for:

- the version (Settings → Help) and the device,
- whether you use the image or the packages,
- what you did, what you expected and what happened,
- the log, if it helps: [Collecting logs](docs/troubleshooting.md#collecting-logs) writes everything useful into one file.

Remove addresses, names, calendar links and keys first. Report security problems [privately](SECURITY.md#reporting-a-vulnerability), not as
an issue.

Everyone who takes part is expected to follow the [code of conduct](https://github.com/lidolee/pidash/blob/master/.github/CODE_OF_CONDUCT.md).

## Suggesting a feature

Please open an issue before you write a larger change, so that we can agree on the approach. Two questions decide most cases:

- Can it delay or stop the call to prayer? Then it needs another design.
- Does it work without an account or a server elsewhere? PiDash belongs to the person who runs it.

Other programs can use the [HTTP API](docs/api.md) without any change to PiDash.

## Changing code

1. Set up the project as described in [docs/development.md](docs/development.md).
2. Create a branch from `master`.
3. Keep a pull request to one subject, and add a test for changed behavior.
4. Run the [checks](#checks) that belong to what you touched.
5. Describe in the pull request what changes for the user, and how you tested it. Say so if you could not test on a real device.

A commit message is one plain sentence in English that says what is true after the commit, usually with the area in front, for
example `Updater: security updates install themselves only from named sources`.

## Checks

A pull request is merged when the check `CI OK` is green. It collects the jobs of `.github/workflows/ci.yml` and
`.github/workflows/rust-checks.yml`; these two files are the source of truth. You can run nearly all of it before you push.
All commands are run from the top folder of the repository.

**If you touch Rust** (`src/`, `tests/*.rs`, `Cargo.toml`). CI passes `--locked`, so commit `Cargo.lock` whenever it changes:

```sh
cargo fmt --check
cargo clippy --no-default-features --all-targets --locked -- -D warnings
cargo test --no-default-features --locked
```

If you change the audio engine, also with audio (needs a C compiler, `pkg-config` and the ALSA headers):

```sh
cargo clippy --features audio --all-targets --locked -- -D warnings
cargo test --features audio --locked
cargo build --features audio --locked
```

CI repeats the tests and a release build with the Rust version of Enterprise Linux 10, checks that the code compiles with
the `rust-version` of `Cargo.toml`, and looks for known vulnerabilities in the dependencies (`cargo-audit`). If you change
the version: `bash .github/scripts/check-version.sh`.

**If you touch the web interface, the extensions or the relay page** (`web/`, `extensions/`, `relay/`). The first command needs
[Deno](https://deno.com) and Python 3, the other two Node.js and Chrome:

```sh
./scripts/check-js.sh
npm ci --prefix tests/lighthouse --ignore-scripts --no-audit --no-fund
node tests/lighthouse/guard.mjs
```

The pages are compiled into the program and compared by its tests, so also run the Rust tests.

**If you touch shell scripts or workflows.** CI uses shellcheck 0.12.0 and actionlint 1.7.12:

```sh
git ls-files -z '*.sh' | xargs -0 shellcheck
actionlint
python3 -m py_compile scripts/*.py packaging/libexec/*.py
git ls-files -z 'scripts/*.js' | xargs -0 -r -n1 node --check
bash .github/scripts/tests/test-cargo-deps-hash.sh
bash .github/scripts/tests/test-check-artifact.sh
bash .github/scripts/tests/test-rpm-proof-needed.sh
```

**If you touch the documentation** (`docs/`, `SECURITY.md`, `CONTRIBUTING.md`). This builds the pages and checks every
internal link; it downloads mdBook and replaces the folder you name:

```sh
bash .github/scripts/build-docs.sh /tmp/pidash-docs
```

**If you touch packaging** (`packaging/`, `scripts/`, `.github/`). The spec is compared with the repository by
`cargo test --no-default-features --locked --test packaging_spec`. The scripts and services have tests of their own:

```sh
sh tests/packaging/test-audio-conf.sh
sh tests/packaging/test-snapclient-run.sh
sh tests/packaging/test-geb-route.sh
bash tests/packaging/test-speaker-helper.sh
bash tests/packaging/test-plugins-helper.sh
bash tests/packaging/test-boot-access.sh
bash tests/packaging/test-wifi.sh
bash tests/packaging/test-update.sh
bash tests/packaging/test-site-packages.sh
bash tests/packaging/test-image-setup.sh
bash tests/packaging/test-screen-policy.sh
python3 tests/packaging/test-dirigera-daemon.py
```

For such a change CI also builds the packages and installs them, and plays updates from a release to a device in containers.
The first is described under [Packages](docs/development.md#packages); the second needs podman and takes several minutes:

```sh
bash tests/packaging/test-repo.sh
```

**Always.** CI searches every commit of the pull request for passwords, keys and tokens (gitleaks, rules in `.gitleaks.toml`).
Removing a secret in a later commit does not help: it must never be committed.

## Style

- Code, comments, commit messages and documentation are in English.
- Comments explain a reason, a limit or a hardware quirk, not what the code already says.
- New dependencies need a good reason.
- Visible texts exist in English, German and Italian, see [docs/i18n.md](docs/i18n.md). If you do not speak one of them, say so in the pull request.
- Never commit secrets or private data. Use examples such as `192.0.2.10`, `wall-1` and "Living room".
