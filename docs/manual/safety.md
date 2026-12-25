# TX safety and telemetry

## Live meters

With a radio that reports them (FlexRadio, Hamlib, the simulator), the top bar shows live output power and SWR while transmitting, and `DRV:<n>%` for drive. While idle on receive, when there is no output to measure, the output reading shows the drive setting instead (`OUT:45%` rather than `OUT:0.0W`), and the separate `DRV` item is hidden. This also works in the slim layout. It is the drive level, not measured power. After each transmission the event log records `TX meter: 28.7W SWR 1.27:1`. Soundcard-only (VOX) setups have no meters.

**Hamlib:** if the rig does not report watts and `rigctld` cannot convert its power meter, no power reading is shown, the log says once that the power limit **cannot be enforced**, and only the SWR limit applies.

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

## Adjusting the SWR limit

`:swr +` and `:swr -` raise or lower the **limit** (the measured SWR can't be set) by the SWR step, 0.1 unless changed with `:swr-step` or `--swr-step`.

A step is always a fraction, never a whole number: `2` or `.2` means 0.2, and `02` or `.02` means 0.02. A sign with a value is a one-off change (`:swr +2`, `:swr -02`); a number without a sign is the limit itself (`:swr 2.5`).

Lowering stops at 1.0 and never turns the limit off. If the limit is off, `+`/`-` leave it off. There is no upper bound, so each `:swr +` loosens the protection. `:save` keeps the limit and step.

## Halting

`H`, `Esc`, `:halt`, or switching TX off with `T` / `Space` stops transmitting and **stays stopped**. The armed queue, the answering machine, courtesy 73s and incoming callers cannot restart TX. A caller who arrives while halted waits on the answering machine. You resume by pressing `T`, calling CQ (`C`, `:cq`), calling a station yourself, or arming the queue (`A`, `:arm`).

## When F8nt will not transmit

- The radio is not connected.
- The dial is outside the ham bands. TX is also switched off when you tune out of band.
- A safety lockout is active.
- **FlexRadio:** F8nt's slice has been removed or is no longer the transmit slice, or the radio refuses the transmit command. The event log shows `Flex: not transmitting …` or `Flex: radio refused to transmit …`.
- **Hamlib and VOX:** there is no soundcard output device.

A transmission that is refused or cut short is **not counted**: the QSO does not advance or get logged on it, and the message is tried again in your next slot. The event log shows `TX did not complete — not counted`.

## Stuck transmitter protection

If something goes wrong part-way through a transmission, F8nt tries to unkey the radio:

| Case | What happens |
|------|--------------|
| The radio never reports the end of a transmission | After a slot's grace F8nt sends an unkey and logs `SAFETY: transmission overran its slot` |
| TCI server stops asking for audio | The driver unkeys about 1.5 s after the audio should have ended |
| TCI connection drops mid-transmission | An unkey is sent again on reconnect |
| `rigctld` is slow or drops after the key command | The unkey is retried, including on a new connection, until it is accepted. If F8nt has to quit without delivering it, the log says `CHECK THE RADIO` |

These cannot help if the computer or network is gone. Set your radio's own transmit time-out timer as well.

[← Manual index](README.md)
