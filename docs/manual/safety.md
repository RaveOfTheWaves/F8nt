# TX safety and telemetry

## Live meters

With a radio that reports them (FlexRadio, Hamlib, the simulator), the top bar shows live output power and SWR while transmitting, and `DRV:<n>%` for drive. While idle on receive, when there is no output to measure, the output reading shows the drive setting instead (`OUT:45%` rather than `OUT:0.0W`), and the separate `DRV` item is hidden. This also works in the slim layout. It is the drive level, not measured power. After each transmission the event log records `TX meter: 28.7W SWR 1.27:1`. Soundcard-only (VOX) setups have no meters.

## PA temperature and supply voltage

FlexRadio and TCI radios can also report the power amplifier temperature and the DC supply voltage, shown as `PA:38C 13.8V`. On wide screens they follow the limits in the top bar; in the slim layout they sit beside the slot timer. Run `:temp` to see both readings and the temperature limit. Temperature is always in °C, whichever distance units you use. Over TCI the server needs to support TCI 2.0 or later. A radio that does not report a value shows nothing for it, and `:temp` says `not reported`.

The voltage is for information only: there is no voltage limit.

**Hamlib:** if the rig does not report watts and `rigctld` cannot convert its power meter, no power reading is shown, the log says once that the power limit **cannot be enforced**, and only the SWR limit applies.

## Safety limits

| Setting | Default | What it does |
|---------|---------|--------------|
| `--max-tx-watts <W>` / `:max-watts <W>` | `35` | Abort TX if measured output goes above W watts |
| `--max-swr <X>` / `:max-swr <X>` | `2.0` | Abort TX if measured SWR goes above X |
| `--max-pa-temp <C>` / `:temp <C>` | off | Lock out TX if the PA is hotter than C °C ([details](#temperature-limit)) |

Set any of them to `0` to turn that limit off (`:temp off` also works). Turning off the power or SWR limit is not recommended. `:save` stores them in your config. The current limits show in the top bar as `LIM:35W/2.0`.

The power meter is instantaneous, so a brief spike is not acted on:

- Power must stay over the limit for **1 second**.
- At about 1.4 times the limit or more (50 W against 35 W) it is acted on at once.
- After F8nt changes the drive, the second is counted only once the radio has had 1.5 seconds to settle.

A spike that passes by itself is noted in the event log with its peak and length (`power spike: peak 36.3W for 0.20s`). SWR and temperature are acted on as soon as they are read.

When the power or SWR limit is exceeded F8nt first tries to fix it by backing off. It aborts that transmission, cuts the radio drive by **5%**, and leaves TX enabled so the next slot retries at the lower power. It does this up to **three times (15% in total)**, and a transmission that finishes within the limits resets the count. If the radio still reports an overage after the third cut, or the drive level isn't known, F8nt does the full stop:

1. aborts the transmission and drops PTT,
2. disables TX, disarms the queue, and drops the active QSO,
3. locks out all transmitting, including queue picks and courtesy 73s, and shows a red **TX LOCKOUT** in the top bar a `SAFETY:` line in the event log, and a large red **TX SAFETY TRIP** pop-up over the whole screen (with a terminal bell) that names the measured value and the limit.

Press `T` or run `:safety reset` to clear the lockout. `Enter` or `Esc` dismisses the pop-up without clearing it, so the red `TX LOCKOUT` stays in the top bar. If the problem is still there, the next transmission trips it again.

Notes:

- The limits are strict: exactly 35.0 W or 2.00:1 is allowed.
- Readings in the first 400 ms of a transmission are ignored so the key-down ramp does not cause false trips.
- `+` will not raise drive while the last measured output is already at the watt limit.
- Checks run on the UI tick (about 30 times a second). They are a backstop, not a replacement for your radio's own protection.

## Temperature limit

The temperature halt is **off** until you set it, with `:temp 70` or `--max-pa-temp 70` (30 to 120 °C from `:temp`). Watch what your radio reads during a busy stretch before choosing a value. `:save` keeps it.

It differs from the power and SWR limits:

- It is checked whenever F8nt is transmitting, TX is enabled or the queue is armed, not only during a transmission. Plain receiving with TX off is left alone.
- There is no drive back-off and no 400 ms key-down allowance: going over the limit does the full stop and lockout straight away.
- F8nt does not resume by itself when the radio cools. Press `T` or run `:safety reset`; if the radio is still too hot, enabling TX or arming the queue trips it again.
- It only works while the radio reports a temperature. Check with `:temp` before relying on it.

The reading turns yellow within 5 °C of the limit and red above it.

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
