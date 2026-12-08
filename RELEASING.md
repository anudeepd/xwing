# Releasing X-wing

X-wing ships one self-contained platform wheel per target. The wheel carries
the Rust binary and the embedded frontend, and the `ldap` feature is compiled
in. Python is only the packaging host: `pip install` puts `xwing` on `PATH`,
and there are no Python runtime dependencies.

1. Run the **release** workflow from `main` with `publish` enabled. Choose
   `current` for a version already set in `Cargo.toml` (the first Rust
   release, 0.5.0), or `patch`/`minor`/`major` to bump it.
2. The workflow runs Rust tests and clippy, frontend lint/tests/typecheck, the
   bundle freshness check, and the Playwright suite. It then sets the version
   in `Cargo.toml`, `Cargo.lock`, `scripts/package.json`, and
   `scripts/package-lock.json`, builds and smoke-tests a wheel on each target,
   validates the exact 6-wheel set with `scripts/verify_release_wheels.py`,
   publishes the wheels to PyPI through trusted publishing, and creates the
   `v<version>` tag and GitHub Release.
3. To preview, run with `publish` off. The wheels are kept as
   `xwing-wheel-<target>` artifacts. Nothing is tagged, committed, or published.

## Targets

| Target | Runner |
| --- | --- |
| `x86_64-unknown-linux-gnu` | `ubuntu-24.04` |
| `aarch64-unknown-linux-gnu` | `ubuntu-24.04-arm` |
| `x86_64-unknown-linux-musl` | `ubuntu-24.04` (`musllinux_1_2`, smoke-tested in `python:3.12-alpine`) |
| `aarch64-apple-darwin` | `macos-15` |
| `x86_64-apple-darwin` | `macos-15-intel` |
| `x86_64-pc-windows-msvc` | `windows-2025` |

Each wheel is installed into a fresh virtual environment and tested twice: once
without LDAP and once with an LDAP config that must redirect to the login page.

## PyPI trusted publishing

The `pypi-publish` job uses OIDC. Configure the publisher on PyPI with:

- Owner: `anudeepd`
- Repository: `xwing`
- Workflow name: `release.yml`
- Environment: `pypi`

Create the `pypi` environment in the GitHub repository settings if it does not
exist. No PyPI API token is stored in GitHub Actions.
