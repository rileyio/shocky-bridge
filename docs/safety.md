# Safety rules

What the bridge will and will not send, in the order the checks run. Every
value below has one owner: the avatar's menu owns the intent, `config.toml`
owns the limits, and the engine owns the decision.

## The ladder

1. **Armed.** A disarmed bridge does no PiShock work at all. The client is
   closed, tests are refused, and the avatar's `codeon` is held false. The one
   exception is the notification beep, below.
2. **`dry_run`.** On by default. A roll still happens, still updates the
   avatar's digit, and never reaches the API. `dry_run` means "no actuation",
   not "no traffic": the notification beep still goes out if it is enabled.
3. **Cooldown.** The live `cooldownset`. A roll that arrives inside it is
   logged and dropped.
4. **Rate limit.** `max_commands_per_minute`. Logged and dropped, no beep.
5. **Range rules.** The values below, applied before anything leaves.

## The intensity band

`minroll` and `maxroll` are the avatar's band in percent. `hard_cap_percent`
is Shocky's ceiling. They are combined in a fixed order:

1. Clamp both radials to 1–100.
2. If `min > max`: the floor becomes 1 %, the avatar's ceiling stands. Logged.
3. Cut the top at the hard cap. The cap only ever truncates; it never pins.
4. If that leaves no band (`min` above the cap): the floor becomes 1 % under
   the cap. Logged.
5. `min == max` is legal and always rolls that one value.
6. Roll uniformly inside the resulting band. The number rolled is the number
   sent and the number the avatar displays.

| `minroll` | `maxroll` | cap | Rolls | Why |
| --- | --- | --- | --- | --- |
| 10 | 25 | 20 | 10–20 | the cap narrows the top |
| 10 | 25 | 100 | 10–25 | untouched |
| 50 | 30 | 100 | 1–30 | conflict: the floor drops |
| 50 | 30 | 20 | 1–20 | conflict, then the cap |
| 30 | 50 | 20 | 1–20 | empty band: the floor drops |
| 15 | 15 | 20 | 15–15 | one value is legal |
| 0 | 9 | 20 | 1–9 | the floor is never below 1 % |
| 100 | 100 | 20 | 1–20 | empty after the cap |

A band of one value is not a conflict: it rolls that value every time. Only
`min > max` and a floor above the cap are repaired, and both are reported.

## Duration

`duration` arrives as a radial (seconds ÷ 10) and is the **top** of a range,
not a fixed length:

- the radial is clamped to 1–10 s at the OSC boundary;
- the ceiling is `min(radial, max_duration_secs)`;
- the roll is uniform in `1…=ceiling`.

`max_duration_secs` cannot exceed the 10 s hard cap. PiShock accepts longer
durations; this bridge does not. So OSC 9 s with `max_duration_secs = 3` rolls
1–3 s and says so in the log.

## What is written back

The ten-second push sends the **effective** band and duration, so the avatar
shows the values the bridge will use, not a raw radial it would refuse to
honour:

- `minroll` / `maxroll`: the repaired, capped band;
- `duration`: the capped ceiling;
- `randomnum`: the rolled intensity of the last roll, sent or suppressed.

The avatar's own radials are kept internally, so raising a cap in Settings
widens the band again without the avatar resending anything.

## Reported, not silent

A repair or a cap is written to the log once per change, not once per push:

```
warn  band conflict: minroll 50 > maxroll 30 — rolling 1–30 %
info  band 10–25 % → 10–20 % (hard_cap_percent 20 %)
warn  band empty: minroll 30 % is above the 20 % hard cap — rolling 1–20 %
info  duration 9 s → 3 s (max_duration_secs 3 s)
info  band: 10–25 % (no longer clipped)
```

A roll that a gate stopped still shows the avatar what was rolled:

```
warn  * shock 17%  ⏱︎ 3s  ✗ dry run — nothing sent (dry_run is on in Settings)  ⟳ 10s
```

## Notification beeps

`notify_beep` (off by default) sends one PiShock beep after an event that
occurred:

- a roll that was sent, or would have been sent under `dry_run`, and whose band
  or duration had to be repaired or capped;
- a real contact pulse in shock or vibrate mode while the bridge is not armed.

It never fires for a radial change alone, for the ten-second push, for a
Settings edit, for an idle-mode poke, or for the rate limit. It is the only
PiShock send allowed while disarmed, and it cannot express shock or vibrate:
every request is `Operation 2`, 1 s, 1 %.

Beeps are spaced by one second and one in flight at a time, because each is an
HTTPS request. A rejected beep logs once and stops the beeps until Settings are
saved again.
