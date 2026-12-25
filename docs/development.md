# Development

## Setup

```bash
git clone https://github.com/angristan/fast-resume.git
cd fast-resume
cargo run --
```

Install the repository hooks if you have `pre-commit` available:

```bash
pre-commit install
```

## Validation

Run the same core checks used by CI:

```bash
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
nix flake check --no-update-lock-file
git diff --check
```

CI fails on any Clippy warning. Fix warnings or add a narrow, explicit `#[allow]` with a reason.

## Project layout

```text
fast-resume/
├── src/
│   ├── main.rs             # Clap CLI and resume process handoff
│   ├── config.rs           # Agent metadata, paths, and schema version
│   ├── model.rs            # Normalized session model
│   ├── output.rs           # Human tables and stable JSON envelopes
│   ├── refresh.rs          # Concurrent incremental refresh orchestration
│   ├── index.rs            # Tantivy index facade and process locks
│   ├── index/              # Schema, documents, queries, and statistics
│   ├── query.rs            # User query and filter parsing
│   ├── search.rs           # Search engine facade
│   ├── stats.rs            # CLI statistics output
│   ├── adapters/           # Agent parsers and resume commands
│   ├── tui.rs              # Terminal lifecycle and event loop
│   └── tui/                # State, input, rendering, preview, layout, and images
├── tests/                  # CLI integration tests
├── assets/                 # Project and agent artwork
├── python/                 # Compatibility wrappers packaged in wheels
├── skills/                 # Portable Agent Skills embedded by the CLI
├── docs/                   # User and contributor documentation
├── Cargo.toml              # Rust dependencies and binary metadata
├── pyproject.toml          # Maturin/PyPI metadata
├── flake.nix               # Nix package, app, checks, and development shell
├── flake.lock              # Pinned standalone Nixpkgs revision
└── nix/package.nix         # Source-based Rust package derivation
```

## Main components

| Component | Library |
| --- | --- |
| Terminal UI | [Ratatui](https://ratatui.rs/) |
| Terminal handling | [Crossterm](https://github.com/crossterm-rs/crossterm) |
| CLI | [Clap](https://docs.rs/clap/latest/clap/) |
| Search | [Tantivy](https://github.com/quickwit-oss/tantivy) |
| JSON | [serde_json](https://docs.rs/serde_json/latest/serde_json/) |
| SQLite | [rusqlite](https://docs.rs/rusqlite/latest/rusqlite/) |

## Packaging

The Nix flake builds directly from the repository source and committed
`Cargo.lock`. Its package version comes from `Cargo.toml`, so release commits do
not need a separate Nix version bump. CI checks the package on Linux and macOS.

Each native runner builds `fr` once with Maturin, which checks platform compatibility and writes an uncompressed wheel. The runner installs it and tests both commands. The Linux builds use manylinux2014 (glibc 2.17).

A Linux job compresses the wheels, preserving their metadata, SBOMs and file contents. It copies each wheel's `fr` into the corresponding GitHub archive and npm package. Homebrew uses the GitHub archives. The npm launcher selects a native version such as `2.7.0-linux-x64` through an alias in `optionalDependencies`.

Pull requests and pushes to `master` run the native builds and packaging tests without publishing. To test retry logic locally with simulated registries, run `bash .github/test-release.sh` on Linux with `jq` and OpenSSL.

### Releasing

Run `gh workflow run CI --ref master` with the default inputs. After Linux checks pass, semantic-release chooses the next version from the Conventional Commits, updates the changelog and package versions, and creates the tag. If there is no new version, the workflow stops.

The four native builds use the tagged commit. After packaging and Linux smoke tests, Actions saves all 13 files together as `release-<tag commit SHA>`. GitHub, PyPI and npm publish independently from that bundle. The GitHub job checks existing archive hashes and uploads missing files. Homebrew runs after all archives are available. npm waits for the four native versions to appear in the registry before publishing the launcher.

### Resuming a partial release

If a build or packaging job failed before the bundle was saved, use **Re-run failed jobs** on the original run. This reuses successful builds. Avoid **Re-run all jobs**.

Once the bundle exists, retry a channel from `master` with the latest release version (without `v`):

```bash
gh workflow run CI --ref master -f release_version=2.18.0 -f publish=npm
```

Choose `npm`, `pypi`, `github` (includes Homebrew), or `all` (default). The retry skips compilation and packaging. It requires the original manual run's unexpired bundle and stops if an existing file differs. Older releases, including 2.17.1, have no such bundle. If it is missing or expired, investigate before rebuilding: a new binary can invalidate published checksums.

### npm publishing setup

npm requires a package to exist before it can have a trusted publisher. Claim the package once from an interactive npm session without making the bootstrap version `latest`:

```bash
npm login
npm publish ./npm/fast-resume --access public --tag bootstrap
npm trust github fast-resume \
  --repo angristan/fast-resume \
  --file workflow.yml \
  --allow-publish
```

The account must use 2FA. The trusted publisher is organization or user `angristan`, repository `fast-resume`, and workflow filename `workflow.yml`. The release workflow then publishes every native variant and the launcher through GitHub OIDC with provenance. It does not use an npm token. After a successful OIDC release, disallow token publishing in the npm package settings.

## Documentation

Keep the README focused on discovery and first use. Put detailed user workflows in [usage](usage.md), installation-specific material in [installation](installation.md), and implementation details in [how it works](how-it-works.md).
