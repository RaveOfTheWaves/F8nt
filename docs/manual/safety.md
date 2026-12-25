# TX safety and telemetry

## Live meters

With a radio that reports them (FlexRadio, Hamlib, the simulator), the top bar shows live output power and SWR while transmitting, and `DRV:<n>%` for drive. While idle on receive, when there is no output to measure, the output reading shows the drive setting instead (`OUT:45%` rather than `OUT:0.0W`), and the separate `DRV` item is hidden. This also works in the slim layout. It is the drive level, not measured power. After each transmission the event log records `TX meter: 28.7W SWR 1.27:1`. Soundcard-only (VOX) setups have no meters.

## Safety limits

| Setting | Default | What it does |
|---------|---------|--------------|
| `--max-tx-watts <W>` / `:max-watts <W>` | `35` | Abort TX if measured output goes above W watts |
| `--max-swr <X>` / `:max-swr <X>` | `2.0` | Abort TX if measured SWR goes above X |

Set either to `0` to turn that limit off (not recommended). `:save` stores them in your config. The current limits show in the top bar as `LIM:35W/2.0`.

When a limit is exceeded F8nt first tries to fix it by backing off. It aborts that transmission, cuts the radio drive by **5%**, and leaves TX enabled so the next slot retries at the lower power. It does this up to **three times (15% in total)**, and a transmission that finishes within the limits resets the count. If the radio still reports an overage after the third cut, or the drive level isn't known, F8nt does the full stop:

1. aborts the transmission and drops PTT,
2. disables TX, disarms the queue, and drops the active QSO,
3. locks out all transmitting, including queue picks and courtesy 73s, and shows a red **TX LOCKOUT** in the top bar a `SAFETY:` line in the event log, and a large red **TX SAFETY TRIP** pop-up over the whole screen (with a terminal bell) that names the measured value and the limit.

Press `T` or run `:safety reset` to clear the lockout. `Enter` or `Esc` dismisses the pop-up without clearing it, so the red `TX LOCKOUT` stays in the top bar. If the problem is still there, the next transmission trips it again.

Notes:

- The limits are strict: exactly 35.0 W or 2.00:1 is allowed.
- Readings in the first 400 ms of a transmission are ignored so the key-down ramp does not cause false trips.
- `+` will not raise drive while the last measured output is already at the watt limit.
- Checks run on the UI tick (about 30 times a second). They are a backstop, not a replacement for your radio's own protection.

[← Manual index](README.md)
