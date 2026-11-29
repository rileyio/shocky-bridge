# Pages, log, banners, mouse

## Settings

Sections run in this order, each with its mark:

| Section | Mark | Holds |
| --- | --- | --- |
| Account | `@` | `username`, `apikey`, `name`, `share_code` |
| Safety | `!` | `dry_run`, the caps, `require_power`, `swap_modes`, `notify_beep`, `warn_name_override` |
| PiShock | `~` | `transport`, `broker_protocol` |
| Historical | `#` | `GAMEON`, `minroll`, `maxroll`, `duration`, `cooldownset`, `funTPtype`, `LastGambaVal`, `NumberofShocks` |

The mark has its own two-cell column, so every section name — and the `section`
header — shares a left edge. The marks are one cell wide on purpose. The emoji
they replaced measured two cells in the buffer but not always the same width in
a terminal, which pushed `Safety` one column left of the others; and a two-cell
glyph is also what lets the renderer tear a row, because ratatui's crossterm
backend advances the cursor one column per printed cell. `cargo test` asserts
that no span the settings table or the log builds is wider than one cell.

Everything above Historical is editable. Historical rows are dim and italic,
record the last session, and refuse to change: `space` and `enter` only log that
they are historical, and the arrows have nothing to move. The collar's menu owns the live values; those
rows are the fallback the engine uses until the avatar reports its own.
`LastGambaVal` and `NumberofShocks` are the exception — they keep counting as
commands fire. Being history, they never count as unsaved changes.

### Staged edits and Ctrl+S

Edits go into a draft. The live config, the engine, and the PiShock client keep
the old values until `ctrl+s` saves. That is why the Settings page shows a
persistent yellow banner while the draft differs from disk:

```
unsaved settings — Ctrl+S saves and applies them; not live yet
```

A successful save writes the draft, makes it live, applies the safety caps to
the engine, and reconnects PiShock only if the account or transport changed.
The power switch is never touched: armed stays armed, disarmed stays disarmed.
A failed write leaves the draft dirty and nothing is applied.

Leaving Settings with unsaved changes asks first (`tab`, the page number keys,
or a footer tab click):

- `ctrl+s` — save and go
- `d` — discard and go
- `esc` — stay

The quit prompt uses the same rule. Plain `s` never saves.

### Text fields

`enter` or `space` opens a text field. It is drawn as a fixed-width shaded band,
not just coloured text, with the usual blinking cursor. Long values keep their
tail visible. The value only moves into the draft when the edit is committed
with `enter`; `esc` cancels.

Secrets (`apikey`, `share_code`) stay masked while they are being edited: the
full stored length is shown as `*`, with the last four characters left visible.
Pressing a key starts a replacement and reveals what is being typed; `enter`
without a change is a no-op, so a masked value can never overwrite the stored
key. A new key stays visible until it is committed, then it is masked again.

### Value fields

`enter` or `space` opens a bool, number, percentage or choice with arrows on
both sides. `left`/`right` change it; `enter` commits; `esc` reverts. Bools and
choices always have both directions available. Numbers dim the arrow that has
reached its bound and stop moving there. `enter` never toggles or increments a
value from outside its editor.

## Tests page

The first column says where the test runs:

| Mark | Meaning |
| --- | --- |
| `⇄` | OSC/VRChat only; never reaches the PiShock API |
| `↯` | PiShock command; only runs while the bridge is armed |

`↯` is a one-cell zigzag on purpose: the emoji bolt measures two cells in
terminal width tables, and a two-cell glyph can tear the row it is drawn in.

The last three actions are the PiShock ones. Clicking or pressing `enter` on
one while not armed only raises a ten-second info banner: the companion must be
in Armed mode before a PiShock test can send. `dry_run` is reported separately.

The OSC actions are limited to the OSC link. `capture pokes` needs a live link
(VRChat has been heard recently); the outbound tests need a running socket.
A missing link, a failed send, or a capture that ends with zero rises raises a
ten-second warning banner.

The codec self-check is no longer on this page. It is a T0 diagnostic, not a
VRChat test; run `shocky-bridge --check-codec` for the grouped report.

## Status page

The left summary pane is the last roll. It draws three bars, each against the
full range rather than the configured band:

| Mark | Value | Full scale |
| --- | --- | --- |
| `↯` | rolled intensity | 0–100 % |
| `⏱︎` | rolled duration | 1–10 s |
| `⟳` | cooldown that followed the roll | 0–100 s |

The intensity mark is PiShock yellow. A fresh install, or one with no prior
roll, says `no command yet`. The bars are a record of the last engine roll; a
manual test command does not rewrite them.

Two marks sit on the intensity and duration bars: a thin white `─` across the
range a roll may use — the effective band, or 1 s to the duration ceiling — and
a thin red `─` over everything the safety cap has taken away. The panel's spare
row is the legend, `─ may land   ─ capped`. The cooldown row has neither: a
cooldown is a set value, not a roll. The marks follow Settings live, so saving a
new `hard_cap_percent` moves the red line at once even though the printed number
is still the last roll.

The same record sits centred in the panel's top border, in brackets:
`[ ↯ Shocked ]` for a shock and `[ ≈ Vibrated ]` for a vibration, each in the
operation's colour. The badge names what was actually sent, after `swap_modes`,
so it flips with the swap. A roll restored from `[history]` at startup has no
operation to name, and the badge is absent until the first roll of the
session.

### Live dashboard and debug live

The middle band is a dashboard of three cards:

| Card | Holds |
| --- | --- |
| `collar` | mode, power, dry run, effective band, hard cap |
| `activity` | pokes, last poke, shock count, cooldown, rate this minute |
| `links · avatar` | OSC health and rx/tx, PiShock health, `onoroff`, `TouchPoint_0`, `codeon` |

A parameter the avatar has not reported shows `—`, never a guess. On a short
terminal the cards lose their last rows before the log loses any.

`v` also flips the middle band: the cards give way to the parameter table,
titled `debug live`, which is the full eleven-parameter contract — type,
direction, value with its gloss, and how long ago it changed. `j`/`k` and a
click move its selection only while it is showing; otherwise the wheel scrolls
the log. `v` again brings the cards back.

## Mouse

Mouse reporting is on, so:

- Click the power switch on the Status page to arm or disarm.
- Click a page tab in the footer to switch pages.
- Click a table row to select it; click the same row again to act on it
  (open its editor or run the test). Two steps rather than a double-click, so a
  stray click can never change a setting or fire a command.
- The wheel scrolls the log when the pointer is over it, and moves the selection
  when it is over a table.
- Hold **Shift** while dragging to select text with the terminal as usual.

Tracking is deliberately narrow: button presses/releases and the wheel
(`?1000` + `?1006`), with no any-motion mode (`?1003`), because hover is never
needed and asking for it makes terminals treat the pane as a pointer-grabbing
surface. The pointer shape is set to the plain arrow with `OSC 22 ; default` on
start and reset on exit. OSC 22 comes from kitty's extensions and is also
implemented by foot and others; a terminal without it keeps its own
pointer.

The quit prompt stays keyboard-only. All hit testing uses the same geometry
helpers as drawing (`ui::frame_regions`, `ui::table_body`), so a click lands on
what is on screen.

## The log

One line per command, with the pieces coloured rather than spread over six
lines of console output:

```
 4s ago  info  * vibrate 7%  ⏱︎ 3s  ✓ Publish successful.  ⟳ 10s
12s ago  error * shock 20%  ⏱︎ 2s  ✗ Not Authorized.  ⟳ 10s
```

`*` opens a command line; then the intensity follows, `⏱︎` the duration, `✓`/`✗`
the result, and `⟳` the cooldown that follows. A roll stopped by a gate uses
the same shape, so the suppressed roll is still on the record:

```
13s ago  warn  * shock 17%  ⏱︎ 3s  ✗ dry run — nothing sent (dry_run is on in Settings)  ⟳ 10s
```

Clamp and repair lines sit above the command they explain, once per change:

```
 2s ago  warn  band conflict: minroll 50 > maxroll 30 — rolling 1–30 %
 2s ago  info  duration 9 s → 3 s (max_duration_secs 3 s)
```

With `notify_beep` on, a beep's outcome follows the event: `notify beep ✓` or
one `notify beep ✗` line that also stops further beeps until Settings are
saved. The mode word is coloured per operation
(shock red, vibrate cyan, beep blue). The age and level columns are fixed width
so nothing shifts.

The `*` is one cell wide deliberately. With the old two-cell bolt at the start
of a scrolling line, the backend printed the rest of that row one column to the
right and left the previous row's characters in place, so a log line could read
`32 %` when the command carried `3 %`. The stored log below is the arbiter.

## Stored log

Everything that reaches the in-memory log is also appended to
`~/.config/shocky-bridge/logs/YYYY-MM-DD.log` — one file per local day, appended
across runs and rotated at midnight without a restart. The relative age is
replaced by an absolute local timestamp, and the `v` filter does not apply: the
file keeps the whole session even while the screen is showing errors only.

```
2026-11-28 00:41:05 info  PiShock online: legacy http · code …D401
2026-11-28 00:41:20 info  * vibrate 3%  ⏱︎ 1s  ✓ Publish successful.  ⟳ 10s
```

`--log-dir` puts the files elsewhere. A directory that cannot be created is
reported once on stderr and the bridge runs without a file; a write that fails
later closes the file for the session and says so in the log. The line is built
from the same `Command` that goes into the request body, so when the screen and
the far end disagree, this file says which one is wrong.

Local time comes from `time`, which ratatui's calendar widget already puts in
the build; `local-offset` is sound there because nothing mutates the process
environment after startup. If the offset cannot be determined, the timestamp
falls back to UTC rather than losing the line.

A poke in `funtype` 2 logs one plain line instead of a command:
`poke ignored: idle is active (funtype 2) — nothing sent`. A poke while the
bridge is disarmed logs `poke ignored: bridge is not armed (gates closed)` and
never writes a display value.

## The power switch

The right end of the weave band holds the bridge's only arming control: a plate
that reads `⏻ ON` in green or `⏻ OFF` in red. Click it, or press `p`, to open or
close the PiShock connection. It never moves anything else on the page, and it
is hidden when the terminal is too narrow to keep it clear of the weave.

While armed, the header shows `ARMED` and a pulse travels along the weave.
Disarmed it reads `NOT ARMED` and the band is frozen: the bolt is replaced by a
pause glyph (`⏸`) and nothing animates. The disarmed app also holds
`codeon = false` on the avatar, re-asserted every ten seconds, so a restart that
skipped the quit path cannot leave the gate open.

## Banners

Up to three banners stack under the header at full width; more than three pages
with `[`/`]`.

- **Yellow** — PiShock is offline and the worker has stopped retrying. It only
  retries on its own if it connected at least once, so a wrong API key cannot
  hammer the service; `R` reconnects.
- **Blue** — a configuration note, such as `account.name` no longer being
  `VRCOSCSHOCK`. Setting `warn_name_override = false` acknowledges it and
  silences the banner, while the settings row stays coloured until the name is
  fixed.

Tests add a transient notice for ten seconds: an unarmed PiShock test, a
disabled or non-live OSC link, a failed OSC send, or a capture that saw no
pokes. Repeating the same notice refreshes it instead of stacking. The Settings
page adds its own persistent unsaved-changes banner while the draft differs
from disk.

`--no-osc` runs the UI without opening the socket, for example when another
program already holds 9001.
