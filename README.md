<h1 align="center">shocky-bridge</h1>

<p align="center">
  A companion app for the <strong>Shocky</strong> PiShock collar avatar in VRChat.<br>
  It bridges PiShock and VRChat's OSC interface.
</p>

<p align="center"><sub><code>0.2.0-beta</code> — early software; expect rough edges.</sub></p>

## Safety

<div style="margin:20px 0; padding:14px 18px; border:1px solid rgba(210,153,34,.45); border-left:4px solid #d29922; border-radius:12px; background:rgba(210,153,34,.10); box-shadow:0 3px 10px rgba(0,0,0,.18);">

<p style="margin:0 0 .6em;"><strong>⚠️</strong> This app sends real electrical commands to a device worn on the body. You assume personal responsibility if you choose to use it.</p>
<p style="margin:0;">Start with <code>dry_run</code> on (the default) and 1% / 1s until you have seen it work. The rules the bridge enforces are in <a href="docs/safety.md">docs/safety.md</a>.</p>
</div>

## Compatibility

The settings keys, the eleven avatar parameters and the roll rules are the ones
the collar's menu already uses, so the avatar needs no changes and an existing
`ShockyVarPull.txt` imports with `--import-legacy`.

Beyond the original companion:

- A single native binary; no Python install.
- Starts disarmed with `dry_run` on, and the power switch is never saved.
- An unusable band or an over-long duration is repaired to a range that works
  and logged, instead of being refused or silently capped by the API.
- Four commands a minute by default, on top of the avatar's own cooldown.
- An opt-in 1 s / 1 % notice that cannot become a shock.
- A live dashboard, and one log file per day beside the config.

## Build and run

Tested on Linux. Requires Rust 1.85+, VRChat with OSC enabled, and the Shocky
avatar installed and worn.

```sh
cargo build --release
./target/release/shocky-bridge
```

The first run writes `~/.config/shocky-bridge/config.toml` (mode 0600). Enter
your PiShock username, API key and share code on the Settings page (`2`), then
arm the bridge with `p`.

Configuration, keys, flags and the stored log are in
[`docs/usage.md`](docs/usage.md). Everything else — the OSC contract, the
PiShock client, the roll rules — is under [`docs/`](docs/README.md).