# PiShock client

Commands go to `https://api.pishock.com/Shockers/OperateByShare/{share_code}` —
the v1 API (spec: `api.pishock.com/swagger/v1/swagger.json`) — with the
`X-PiShock-Api-Key` and `X-PiShock-UserId` headers carrying the API key and the
username. The old `do.pishock.com` host was retired by PiShock (announced
2026-03-20) and 404s everything; `ps.pishock.com/pishock/operate` 401s the old
body-credential shape. The v1 body is `{AgentName, Operation (0 shock / 1
vibrate / 2 beep), Duration (milliseconds), Intensity, IntensityAsPercentage:
true}`.

The share-code route is deliberate: the owner-set caps on the share code (max
intensity, max duration, allowed modes) stay in force, which operating by
owned shocker id would bypass. Fill in `[account]` (or `--import-legacy`), set
a share code, then follow the steps under [Going live](#going-live).

## The key check

Arming sends one `GET https://api.pishock.com/Account`. It is read-only, so it
cannot shock, vibrate or beep. Only the status code is used: the body holds the
account's email addresses and is never read or logged.

| Answer | Status | What happens |
| --- | --- | --- |
| 2xx | `online` | the log says `API key ok` |
| 401, 403 | `failed` | PiShock stays offline; fix the key, then `R` retries |
| anything else, or no answer in 5 s | `unverified` | a warning, and commands still work |

The check cannot vouch for the share code or the username: the API has no
read-only lookup for an arbitrary code, and it ignores a wrong username. A bad
share code shows up on the first command.

A command that arrives while the check is running is dropped, with a log line,
so it cannot fire late. A command that fails to reach PiShock also turns the
status to `unverified`; the next accepted command turns it back to `online`.

## Going live

1. Credentials are edited in the app: `2`, `j`/`k` to `username` / `apikey` /
   `share_code`, `enter`, type, `enter` again. Secrets are visible while you type
   and masked (`…4f86`) afterwards. `--import-legacy` still works.
2. **Arm it.** The app starts `NOT ARMED` and opens no connection at all until
   you flip the power switch on the Status page: click the `⏻ OFF` plate at the
   right end of the weave band, or press `p`. Arming starts the PiShock client;
   disarming closes it at once, cancels anything pending, and releases the
   avatar's cooldown face. No further roll or test is sent after that, but a
   command already on its way to PiShock cannot be recalled. The switch is never
   saved, so every launch starts with it off.
   A disarmed bridge keeps `codeon = false` on the avatar, and says so in the
   log at startup, so a restart after a kill or crash cannot leave the collar
   thinking the companion is still alive.
3. `dry_run` still starts on, so nothing reaches the wire. Turn it off when you
   are ready.
4. Tests page, `beep 1 s` first — no intensity to worry about.
5. Then `vibrate 1 s @ 1 %`.
6. Then `shock 1 s @ 1 %`. There is no separate unlock step: with the switch on
   and `dry_run` off, the command goes straight through the safety chain.

Commands are gated two deep — armed, then `dry_run` off — and then spaced by the
effective `cooldownset`, the cooldown the avatar's menu sets. That value is
live: the collar's menu radial sets it, and the historical value in
`config.toml` is only the fallback until the first read. If a row says
`cooling 7s`, that is what is stopping it.

A roll sends `shock` or `vibrate` depending on `funtype`: 0 shocks, 1 vibrates,
2 is idle and sends nothing at all (one log line says so). `swap_modes` flips 0
and 1 for avatars whose sprites are inverted against the command; it never turns
idle into anything.

A roll sends the intensity the engine rolled, inside the effective band, for
a duration rolled from 1 s to the effective ceiling. Manual tests stay at 1 %
for 1 s. Commands are rate-limited to `max_commands_per_minute` and refused
while `dry_run` is on. PiShock's answer and any error text land in
the log.

## Notification beeps

`[safety] notify_beep` (off by default) sends a single `Operation 2` beep
next to an event that occurred: a roll whose band or duration had to
be repaired or capped, or a real poke in shock/vibrate mode while the bridge is
not armed. The beep has its own one-shot sender over the same HTTP route, so
it works while the armed client is closed — it is the only PiShock request
disarmed mode allows, and it cannot carry shock or vibrate. Beeps do not touch
`randomnum`, `cooldownbool`, the cooldown or the rate-limit budget, and are
spaced by one second. A rejected beep logs once and stays off until Settings
are saved again.
