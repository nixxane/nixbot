# Contributing

Thanks for helping. A few rules keep nixbot easy to review and safe for the people running it.

## Before you start

- **Bug fixes and small improvements:** open a pull request directly.
- **New features:** open an issue first and describe what it does and how it would look. Agreeing on
  the design before the code saves both of us a rewrite.
- Read [AGENTS.md](AGENTS.md): how the code is laid out, how to build and test it.

## Pull requests

- One topic per pull request, kept small. Say what changed and how you tested it.
- `cargo test --workspace` and `cargo clippy --workspace` pass. Tests use folders of their own;
  still set `NIXDECK_DATA_DIR` and `LOCALAPPDATA` to scratch folders first, as a safety net for your own accounts.
- New behaviour comes with a test.
- The window stays one plain file (`app/ui/index.html`) in the existing style.
- No new dependencies without asking in the issue first.
- Features that act on accounts (moving characters, trading, buying) are off until the user turns
  them on, and ask before they do anything that cannot be undone.

## Never commit

- Real logins, passwords, character or account names, server addresses, webhooks or tokens. Use
  made-up names (`login-a@example.test`, `CharA`) in tests and examples.
- Logins in plain text anywhere: in files, logs or error messages (see `src/sys.rs`).
- Data from your own data folder (accounts, profiles, logs).

## Licence and sign-off

nixbot is licensed under AGPL-3.0-or-later. Your contribution is under the same licence.

Sign each commit off to confirm you wrote it, or have the right to submit it, under that licence
(the [Developer Certificate of Origin](https://developercertificate.org/)):

```
git commit -s
```

This adds a `Signed-off-by: Your Name <email>` line. A GitHub no-reply address is fine.
