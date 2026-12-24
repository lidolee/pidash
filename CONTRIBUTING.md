# Contributing to PiDash

Thank you for helping. Bug reports, translations, documentation and code are all welcome.

## Reporting a bug

Open an [issue](https://github.com/lidolee/pidash/issues) with:

- the version (Settings → Help) and the device,
- what you did, what you expected and what happened,
- the log, if it helps: `sudo journalctl -u pidash -b`.

Remove addresses, names, calendar links and keys first. Report security problems [privately](SECURITY.md#reporting-a-vulnerability), not as
an issue.

## Suggesting a feature

Please open an issue before you write a larger change, so that we can agree on the approach. Two questions decide most cases:

- Can it delay or stop the call to prayer? Then it needs another design.
- Does it work without an account or a server elsewhere? PiDash belongs to the person who runs it.

Other programs can use the [HTTP API](docs/api.md) without any change to PiDash.

## Changing code

1. Set up the project as described in [docs/development.md](docs/development.md).
2. Create a branch from `master`.
3. Keep a pull request to one subject, and add a test for changed behavior.
4. Run the checks:

   ```sh
   cargo fmt --check
   cargo clippy --no-default-features --all-targets -- -D warnings
   cargo test --no-default-features
   ./scripts/check-js.sh
   ```

5. Describe in the pull request what changes for the user, and how you tested it. Say so if you could not test on a real device.

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org), for example `fix(audio): reconnect after a restart of
snapserver`.

## Style

- Code, comments, commit messages and documentation are in English.
- Comments explain a reason, a limit or a hardware quirk, not what the code already says.
- New dependencies need a good reason.
- Visible texts exist in English and German, see [docs/i18n.md](docs/i18n.md). If you do not speak German, say so in the pull request.
- Never commit secrets or private data. Use examples such as `192.0.2.10`, `wall-1` and "Living room".
