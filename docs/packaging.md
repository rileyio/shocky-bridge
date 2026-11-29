# Packaging

Two release artifacts are supported: a Windows `.exe` and a Linux
`.AppImage`. Both are single binaries; the app has no installer, no runtime
dependency and no bundled assets. The version in an artifact name is always the
`version` in `Cargo.toml` — see [`release.md`](release.md).

| Artifact | Contains |
| --- | --- |
| `shocky-bridge-<version>-windows-x86_64.zip` | `shocky-bridge.exe`, `README.md` and the licence file |
| `shocky-bridge-<version>-x86_64.AppImage` | the binary, a desktop entry and the icon |

`.github/workflows/release.yml` builds both on a `v<version>` tag or a manual
dispatch and attaches them, with a `.sha256` file each, to the run. A run cut
from a tag, or a dispatch with the publish input checked, also publishes a
prerelease GitHub Release carrying all four files; a plain dispatch leaves them
on the run.

## Windows `.exe`

### Native build

Install Rust with [rustup](https://rustup.rs), then:

```bat
cargo build --release --locked
```

The binary is `target\release\shocky-bridge.exe`. Zip it with `README.md` and
the licence file; the executable stores nothing beside itself.

### Cross-build from Linux

Every dependency is pure Rust or rustls, so the GNU target needs only the
MinGW linker. With a rustup toolchain:

```sh
rustup target add x86_64-pc-windows-gnu
sudo pacman -S --needed mingw-w64-gcc        # Debian: gcc-mingw-w64-x86-64
cargo build --release --locked --target x86_64-pc-windows-gnu
x86_64-w64-mingw32-strip \
  target/x86_64-pc-windows-gnu/release/shocky-bridge.exe
```

Wine can check the result without Windows:

```sh
wine target/x86_64-pc-windows-gnu/release/shocky-bridge.exe --version
wine target/x86_64-pc-windows-gnu/release/shocky-bridge.exe --check-codec
```

That proves the binary starts; it does not prove the terminal UI. Use the
native build, or the `windows-latest` job in the release workflow, before
trusting a cross-built `.exe`.

### What differs on Windows

- The config lives in `%APPDATA%\shocky\shocky-bridge\config\config.toml`, with
  the logs in a `logs` folder beside it. `--config` and `--log-dir` still
  override both.
- The `0600` permission applied on Unix has no Windows equivalent and is
  skipped, so the file holding the API key is protected only by the account's
  own profile permissions.
- The UI needs a virtual-terminal console: Windows Terminal, or the console
  host on Windows 10 and later.
- The executable is not signed, so SmartScreen reports an unknown publisher on
  first run.

## Linux `.AppImage`

An AppImage does not bundle glibc, so the build environment sets the oldest
distribution the artifact runs on. Build in Debian 12, which links against
glibc 2.34 — Debian 12, Ubuntu 22.04, RHEL 9 and anything newer:

```sh
docker run --rm --user "$(id -u):$(id -g)" \
  -e HOME=/tmp \
  -e CARGO_HOME=/src/target/cargo-home \
  -e CARGO_TARGET_DIR=/src/target/bookworm \
  -v "$PWD":/src -w /src \
  rust:1.100-bookworm cargo build --release --locked
```

The result is `target/bookworm/release/shocky-bridge`. Verify the floor with
`objdump -T target/bookworm/release/shocky-bridge | grep -o 'GLIBC_[0-9.]*' |
sort -Vu | tail -1`.

`packaging/appimage.sh` assembles the AppDir and runs `appimagetool`:

```sh
mkdir -p target/appimage
curl -fsSLo target/appimage/appimagetool \
  https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
chmod +x target/appimage/appimagetool

APPIMAGETOOL=target/appimage/appimagetool packaging/appimage.sh
```

The output is `target/appimage/shocky-bridge-<version>-x86_64.AppImage`, and the
script prints its SHA-256. It refuses to run without a built binary or without
`appimagetool`.

The AppDir it builds:

```
AppDir/
  AppRun                  # exec "$APPDIR/usr/bin/shocky-bridge" "$@"
  shocky-bridge.desktop   # Terminal=true, Categories=Utility;
  shocky-bridge.png       # 256x256, also .DirIcon
  usr/bin/shocky-bridge
  usr/share/applications/shocky-bridge.desktop
  usr/share/icons/hicolor/{256x256,scalable}/apps/shocky-bridge.{png,svg}
```

`Terminal=true` is required: the bridge is a terminal UI, and a file manager
launch would otherwise start it with no terminal attached.

## Verifying an artifact

All three commands run on a machine with no collar and no VRChat:

```sh
shocky-bridge --version
shocky-bridge --check
shocky-bridge --check-codec
```

For the AppImage, substitute `./shocky-bridge-<version>-x86_64.AppImage`; if the
system has no FUSE, prefix the call with
`APPIMAGE_EXTRACT_AND_RUN=1`. `--check` writes a default config when none
exists, reports empty credentials as warnings, and exits non-zero only when the
config fails validation.

## Limits

- No code signing and no notarisation: SmartScreen warns on Windows, and macOS
  is not a target.
- The AppImage carries whatever glibc floor the build image had; rebuilding in
  an older image is the only way to lower it.
- Neither artifact includes a config file. The first run writes one and starts
  disarmed with `dry_run` on.
