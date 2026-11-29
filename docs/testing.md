# Testing

| Tier | Needs | What |
| --- | --- | --- |
| T0 | nothing | codec, config, engine rules and the band/duration table against mocks — `cargo test` |
| T1 | VRChat | parameters arrive, `randomnum` moves the digit, **20-poke pulse capture** |
| T2 | PiShock | device info, beep, vibrate, one 1 % / 1 s shock |
| T3 | both | full chain at 1 % / 1 s, cooldown, restart recovery |

T1.2 is the go/no-go: a one-frame contact pulse has to survive VRChat's OSC
batching. If it does not, the fallback is a sibling contact receiver in your own
scene, leaving the avatar package untouched.

The roll band and the duration ceiling are T0 facts: `cargo test` proves every
rolled value stays inside the effective band, including the repaired and capped
cases in [`safety.md`](safety.md). Nothing there needs VRChat or a collar.

With `notify_beep` on, a beep is a T2 fact: it needs a real share code to be
rejected or accepted. Watch for `notify beep ✓` after a clamped roll, and for
`notify beep ✗` on a share code without beep rights.

The Tests page marks each action with where it runs: `⇄` means OSC/VRChat only,
`↯` means a real PiShock command. Only the last three rows (`beep`, `vibrate`,
`shock`) can reach the PiShock API, and only while the bridge is armed. The
OSC rows never send to PiShock; capture needs `osc live`, while the outbound
writes need the socket. A refusal or a failed test raises a ten-second banner.
`simulate poke` while disarmed still proves the write (the `debug live` table
and the log show it), but the avatar will not animate it: `codeon` is held false,
and that is what keeps a disarmed poke from latching the cooldown face. Arm
first when you want to see the face.

## Codec self-check

The codec check is a T0 diagnostic: it does not talk to VRChat or PiShock. It
checks 11 parameter packets, 11 reverse address mappings, the parameter table,
one OSC bundle, and argument coercion. Run it with:

```sh
shocky-bridge --check-codec
```

It prints one line per group and exits non-zero on failure. The same checks run
under `cargo test`; the Tests page no longer carries it.

## Capturing the poke pulse (T1.2)

This is the one measurement that decides whether the bridge can be triggered by
poking the collar at all.

1. Load the avatar with OSC enabled, start `shocky-bridge`, and confirm the
   header says `osc live` (VRChat is connected).
2. Press `3`, select `capture pokes (T1.2)`, press `enter`.
3. Poke the collar 20 times at a normal rate.
4. Press `enter` again. The log summarises: `capture stopped: N rises, M falls,
   last width … ms`.

Each rise is a `TouchPoint_0` that survived VRChat's batching. Anything close to
20/20 means the trigger is usable. If most are missing, the fallback is a
sibling contact receiver in your own scene — the avatar package stays untouched.
`last width` tells you how the one-frame pulse was rendered to the bridge; a
width of zero or a single frame is expected.
