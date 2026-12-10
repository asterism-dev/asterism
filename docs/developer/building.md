# Building from source

## Prerequisites

- **macOS.** The desktop app is macOS-only; CI and releases run on `macos-15`.
- **Rust**, stable toolchain, with `clippy` and `rustfmt` for `make lint`.
- **Node.js**, current LTS, with npm.
- **git**, which the daemon uses for worktrees and the build uses to stamp a build id.
- **[uv](https://docs.astral.sh/uv/)**, only for `make docs`.

Install the frontend dependencies once:

```sh
cd apps/desktop
npm ci
```

## Make targets

All targets run from the repository root.

| Target | What it does |
|---|---|
| `make dev` | Builds the sidecars and the mobile app, then runs `tauri dev` with hot reload. |
| `make dev-stop` | Stops the development daemon. |
| `make machine-bins` | Builds the daemon and CLI for the platforms the daemon installs on machines into `target/machine/` (see [Machine binaries](#machine-binaries)). |
| `make build` | Builds the release app bundle (`npx tauri build`). |
| `make open` | Opens the built bundle, `target/release/bundle/macos/asterism.app`. |
| `make test` | `cargo test`, then the frontend tests (`npm test`, Vitest). |
| `make lint` | Frontend typecheck, ESLint and Prettier check; `cargo fmt --check`; `cargo clippy --workspace --all-targets -- -D warnings`. |
| `make docs` | Serves this documentation locally with `uvx zensical==0.0.68 serve`. |

### Sidecars

The app bundles the daemon and the CLI as Tauri sidecars. `npm run sidecars` (`apps/desktop/scripts/prepare-sidecars.mjs`) runs `cargo build -p asterism --bins` and copies the binaries to `apps/desktop/src-tauri/binaries/`, suffixed with the target triple. `make dev` and `make lint` run it first, because `tauri dev` and clippy on the Tauri crate need the binaries to exist. `tauri build` runs it with `--release` on its own.

Because of this, the Tauri crate (`apps/desktop/src-tauri`) is a workspace member but not a default member: plain `cargo build` and `cargo test` cover only the three library and binary crates.

### Mobile app

`npm run build:mobile` (in `apps/desktop`) builds the mobile app into `dist-mobile/`, which Tauri bundles as `Contents/Resources/mobile/` and the daemon serves when remote access is enabled. `make dev` builds it first and passes its location to the dev daemon as `ASTERISM_MOBILE_DIR`.

To iterate on the mobile UI, run `npm run dev:mobile`. It serves the mobile entry with hot reload on port 1421 and proxies `/ws` to the daemon's remote listener on `127.0.0.1:$ASTERISM_REMOTE_PORT` (default 7420). Enable remote access for the daemon you proxy to, and pair a device in the browser from Settings → Remote access.

### Development instance

`make dev` sets `ASTERISM_HOME` to `DEV_HOME` (default `~/.asterism-dev`), so the development app starts its own daemon with its own database, worktrees and integration data next to an installed app. The frontend dev server listens on `DEV_PORT` (default `1420`).

To run a second development instance at the same time, give it its own port and home:

```sh
make dev DEV_PORT=1430 DEV_HOME=~/.asterism-dev2
```

Set `DEV_NAME` to show a name other than the hostname at the top of the sidebar, e.g. `make dev DEV_NAME=demo`. It is passed to the daemon as `ASTERISM_NODE_NAME`.

Quitting the app can leave the daemon running, as in a release build. `make dev-stop` sends `shutdown` to the daemon at `$(DEV_HOME)/asterismd.sock`; pass the same `DEV_HOME` to stop a second instance. The app only replaces a running daemon by itself when its version or build id (`git describe --always --dirty`) differs and no session is running, so stop the daemon after changing daemon or integration code to be sure the next `make dev` runs the new build.

### Machine binaries

To connect to a machine, the daemon installs its own `asterismd` and `asterism` there, taken from `<platform>/` under `ASTERISM_MACHINE_BINS` (`linux-x86_64`, `linux-aarch64`, `darwin-aarch64`, `darwin-x86_64`). `make dev` sets it to `target/machine` but does not build it, because the Linux builds take a while. Run this once, and again after changing daemon or CLI code you want on machines:

```sh
make machine-bins
```

`scripts/build-machine-bins.sh` needs Docker. It builds static `linux-x86_64` and `linux-aarch64` binaries in `rust:<version>-alpine` containers (the amd64 one runs emulated on Apple silicon and is slow) and copies the host's debug build as `darwin-*`.

Release bundles carry the same layout in `Contents/Resources/machine/<platform>/`, which the daemon uses when `ASTERISM_MACHINE_BINS` is unset. Tauri bundles `apps/desktop/src-tauri/machine/` (git-ignored) there; `npm run sidecars` creates it empty, because Tauri checks resource paths at compile time, so local builds ship no machine binaries and block machines with "missing machine binaries".

### Server tarballs

Releases also ship the server on its own: `asterism-server-<platform>.tar.gz` for `linux-x86_64`,
`linux-aarch64`, `darwin-aarch64` and `darwin-x86_64`, each with `asterismd`, `asterism` and `web/` (the
`dist-mobile` build) at its root, plus a `SHA256SUMS` for all of them and `scripts/install.sh`. To build one:

```sh
scripts/package-server.sh linux-x86_64 target/machine/linux-x86_64 apps/desktop/dist-mobile out
(cd out && sha256sum asterism-server-*.tar.gz > SHA256SUMS)
```

`scripts/test-install.sh` (Linux) packages the debug build, serves it as a fake release on `127.0.0.1` and
checks `install.sh` against it in a temporary `HOME`: install, a second run, a tampered tarball and an
unsupported platform.

## Continuous integration

`.github/workflows/ci.yml` runs on every pull request, on `macos-15` with stable Rust and Node LTS: `npm ci` in `apps/desktop`, then `make lint` and `make test`. Run both locally before pushing.

## Commits and releases

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat: ...`, `fix(github): ...`, `docs: ...`). They are not only a convention: they drive versioning and the changelog.

Releases are automated with [Commitizen](https://commitizen-tools.github.io/commitizen/), configured in `.cz.toml`:

- `cz_conventional_commits`; tags are `v<version>`.
- The version is read from and written to the workspace `Cargo.toml` (`version_provider = "cargo"`).
- `major_version_zero = true`: while the version is `0.x`, breaking changes bump the minor version.
- `CHANGELOG.md` is updated on every bump.

`.github/workflows/release.yml` runs on every push to `main`:

1. **bump**: `cz bump --get-next` decides whether the commits since the last tag warrant a release. If not, the workflow stops. Otherwise `cz bump` updates the version and changelog, commits, tags, pushes both atomically, and creates a draft GitHub release with the new changelog section as notes.
2. **machine-bins**: builds `asterismd` and `asterism` as static `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` binaries with `cargo-zigbuild` on Ubuntu and uploads them as an artifact.
3. **build**: downloads that artifact into `apps/desktop/src-tauri/machine/linux-*/`, builds both macOS machine sets into `machine/darwin-aarch64/` and `machine/darwin-x86_64/`, then builds the app for `aarch64-apple-darwin` and `x86_64-apple-darwin` with `tauri-action`, signs the updater artifacts and uploads them to the draft release, including the updater's `latest.json`.
4. **server-linux**: builds the web app and packages both Linux server tarballs from the `machine-bins` artifact; **build** packages its macOS tarball the same way.
5. **server-publish**: writes `SHA256SUMS` for all four tarballs and uploads them with `install.sh` to the draft release.
6. **publish**: checks that `latest.json` lists both platforms, then publishes the release as latest.
7. **docs**: calls `.github/workflows/docs.yml` for the new tag, which builds this site with `zensical build --clean` and deploys it to GitHub Pages.

A manual run (`workflow_dispatch`) defaults to a dry run, which builds everything without bumping, tagging, uploading or publishing; runs from any branch other than `main` are always dry runs. `docs.yml` can also be dispatched on its own to redeploy the docs from any ref.
