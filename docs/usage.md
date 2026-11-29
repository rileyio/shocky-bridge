# Running it

How to build, configure and operate the bridge. The screens themselves are
described in [`ui.md`](ui.md); this page covers everything around them.

## What you need

- Linux, the tested platform.
- Rust 1.85 or newer (the crate uses edition 2024).
- VRChat with OSC enabled, which listens on `127.0.0.1:9001` by default.
- The Shocky avatar, installed and worn. The bridge never modifies the avatar
  package.
- A PiShock account: username, API key and the share code of the shocker.

## Build and start

```sh
cargo build --release
./target/release/shocky-bridge
```

The first run creates `~/.config/shocky-bridge/config.toml` with mode 0600 and
reports it on stderr. Nothing is sent until the account is filled in.

1. Press `2` for Settings, and `j`/`k` to the `username`, `apikey` and
   `share_code` rows.
2. `enter`, type the value, `enter` again. Secrets are visible while typing and
   masked once committed.
3. `ctrl+s` saves and applies the draft.
4. Press `1` for Status, then `p` to arm.

Arming is a runtime switch only: **every start begins disarmed**, whatever the
config says. Take the bridge through the Tests page (`3`) before using it with a
live avatar — see [`testing.md`](testing.md).

## Config file

`~/.config/shocky-bridge/config.toml` by default, created 0600 on first run
because it holds the API key and the share code. Do not commit it.

The file has four groups: `[account]`, `[safety]`, `[pishock]` and a read-only
`[history]` block the bridge writes with the values the avatar last reported.
The Settings page edits the first three; everything above `[history]` is the
same data as the TOML.

## Flags

| Flag | Does |
| --- | --- |
| `-c`, `--config <FILE>` | use this config file instead of the platform default |
| `--import-legacy <F>` | import an existing `ShockyVarPull.txt` and exit |
| `--print-config` | print the effective config as TOML and exit |
| `--check` | validate the config, print every problem, exit non-zero on errors |
| `--check-codec` | run the in-process OSC codec check and exit |
| `--no-osc` | run the UI without opening the OSC socket |
| `--transport <T>` | override the PiShock transport: `broker` or `legacy` |
| `--log-dir <DIR>` | put the session logs here (default: `logs/` beside the config) |
| `-h`, `--help` | print the flag list |
| `-V`, `--version` | print the version from `CARGO_PKG_VERSION` |

Use `--no-osc` when another program already holds port 9001: the bridge still
starts, the avatar link reads as disabled, and nothing is sent. `--check` and
`--check-codec` are safe on a machine with no collar attached; neither opens
the socket.

## Keys

| Key | Does |
| --- | --- |
| `1` `2` `3`, `tab` | Status, Settings, Tests |
| `j` `k`, `up` `down` | move the selection |
| `enter` | open the selected row's editor, or run the selected test |
| `space` | Settings: open the editor; Tests: move through the test's options |
| `h` `l`, `left` `right` | change the value inside its editor; on Tests, change the option |
| `ctrl+s` | save the Settings draft and apply it |
| `p` | arm or disarm (the power switch) |
| `v` | swap the dashboard cards for the `debug live` table, and the log to warnings and errors only — the same key does both |
| `r` | reload the config from disk |
| `R` | restart the PiShock client, armed only |
| `[` `]` | page through stacked banners |
| `pageup` `pagedown` `home` `end` | scroll the log (Status) |
| `q`, `esc` | quit — always asks first |
| `ctrl+c` | quit — same prompt |

In a text editor, `enter` commits and `esc` cancels; typing starts a new value.
Mouse: click the power plate to arm, click a footer tab to change page, click a
row to select it and click it again to act on it, and the wheel scrolls the log
or moves the selection. Hold `shift` while dragging to select text normally.
Mouse and banner behaviour are covered in [`ui.md`](ui.md).

The bridge listens on `127.0.0.1:9001` for VRChat and writes to
`127.0.0.1:9000`; both come from `[osc]` in the config.

## Logs

Every line the screen shows is also appended to
`~/.config/shocky-bridge/logs/YYYY-MM-DD.log`, one file per local day, rotated
at midnight without a restart. `--log-dir` moves them. The screen keeps the
last 500 lines and the `v` filter does not affect the file; the format and what
each field means are in [`ui.md`](ui.md).
