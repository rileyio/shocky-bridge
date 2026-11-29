# The interface it drives

Eleven expression parameters, all under `/avatar/parameters/pishock/`.

| Parameter | Type | Written by | Meaning |
| --- | --- | --- | --- |
| `onoroff` | bool | both | Power / GAMEON mirror; false puts the collar to sleep |
| `TouchPoint_0` | bool | avatar | contact pulse, true for one frame |
| `funtype` | int | both | 0 shock, 1 vibrate, 2 beep (excluded from triggers) |
| `minroll` / `maxroll` | float | both | roll band in percent, radial × 100 |
| `duration` | float | both | seconds, radial × **10** |
| `cooldownset` | float | both | seconds, radial × 100 |
| `randomnum` | float | app + engine | rolled intensity / 100, drives the display |
| `cooldownbool` | bool | both | avatar sets it, the app clears it |
| `codeon` | bool | app | companion alive; gates every reaction |
| `randomint` | int | app | idle face, 0..3 |

The avatar is authoritative about nothing and the app about almost everything:
the engine re-pushes its own state every ten seconds.

## Who owns what

`funtype` and the four radials (`minroll`, `maxroll`, `duration`,
`cooldownset`) are live inputs. The collar's menu writes them, and the app takes
them as they arrive: they set the mode and the roll band for the very next
trigger. `onoroff` is likewise the collar's own power state, and gates every
roll while `require_power` is on.

The radials are not used exactly as they arrive. `minroll`/`maxroll` are
repaired when they conflict and truncated by `hard_cap_percent`; `duration` is
the top of a 1…N range and is truncated by `max_duration_secs`. The rules and
their examples are in [`safety.md`](safety.md). The engine keeps the avatar's
raw values, so raising a cap later widens the band again without a resend.

The values in `config.toml` under `[history]` are what those parameters held
**last session**. They are only a fallback, used until the avatar reports its
own value, and they are read-only in the UI.

## What the app writes back

Every ten seconds, and on arming, the app pushes the parameters it owns. The
band and the duration are written as the values the bridge will use,
not the raw radials: if a cap is biting, the avatar shows the capped number.

| Parameter | Written as |
| --- | --- |
| `codeon` | `true` while the power switch is on, `false` when it goes off |
| `funtype` | the effective mode (live, else historical) |
| `minroll` / `maxroll` | the **effective** band in percent / 100, after the repair and the hard cap |
| `duration` | the **effective** duration in seconds / 10, after `max_duration_secs` |
| `cooldownset` | the live cooldown in seconds / 100 |
| `randomnum` | the last rolled intensity / 100 — this is the digit on the collar |
| `randomint` | a fresh idle face, 0..3, re-rolled after each trigger |
| `cooldownbool` | `true` when a command fires, `false` when the cooldown ends |
| `onoroff` | mirrored back only when the avatar has reported a value |

`TouchPoint_0` is never written except by the simulated poke on the Tests page,
and no parameter is ever sent as `Nil`: a value the app does not have is left
alone rather than blanked.

## While disarmed

The power switch is the avatar's gate as much as the PiShock one. A disarmed app
writes `codeon = false` and `cooldownbool = false` immediately at startup, then
again every ten seconds, and logs one line when it first closes the gate.

This matters: the avatar gates every touch reaction on `codeon`, and
its own `shockinputted1`/`vibration` states set `cooldownbool = true` through a
parameter driver; in `funtype` 2 the cooldown face only leaves when
`cooldownbool` goes false. A process that dies without `shutdown()` (kill,
crash, terminal closed) leaves `codeon = true` behind, so without the repeat a
poke after restart would latch the collar's cooldown face until the bridge was
armed. A real poke while disarmed is still counted and releases `cooldownbool`
once, but it never writes `randomnum`, `randomint` or a command. With
`notify_beep` on it also sends the one PiShock request this state allows: a
beep, which cannot carry shock or vibrate. In `funtype` 2
an armed poke is released the same way, because the asset enters its
shock/vibration states even when the engine only reports that idle is active.
