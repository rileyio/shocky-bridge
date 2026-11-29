# Source tree

```
src/
  main.rs        flags, terminal lifecycle, event loop
  config.rs      TOML, defaults, legacy import, validation
  params.rs      the eleven-parameter contract
  osc/codec.rs   OSC 1.0 codec, no dependencies, bounds-checked
  selfcheck.rs   in-process codec round-trip over the real contract (`--check-codec`)
  app.rs         state, settings fields, key handling, the event log
  logfile.rs     the stored log: one append-only file per local day
  ui/            status, settings, tests pages
  engine.rs      the roll: band repair, caps, cooldown, ten-second push
  pishock/       client, legacy HTTP transport, broker v2 stub, one-shot beep sender
packaging/       AppImage script, desktop entry and icon
.github/         CI and the release workflow
```

`docs/` mirrors the runtime concerns rather than the file tree: `README.md` is
the index, `usage.md` (build, config, flags, keys, logs), `osc-contract.md`
(what the avatar reads), `pishock.md` (what the bridge sends), `safety.md` (the
band, the duration cap, what is reported), `testing.md` (tiers T0–T3 and the
T1.2 capture), `ui.md` (pages, log, banners, mouse), `packaging.md` (the
`.exe` and `.AppImage`), and `release.md` (version markers and the
human-approval rule).
