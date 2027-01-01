# Command bar reference

Press `:` to enter a command, `Enter` to run, `Esc` to cancel:

In the command bar, `↑` steps back through the commands you have run this session and `↓` comes forward again. Edit a recalled command before pressing `Enter` if you like. Commands that set the QRZ key are not kept.

| Command | Description |
|---------|-------------|
| `:add <CALL> [--band B] [--mode M] [note]` | Add a callsign to a queue (defaults to `ANY/ANY` if omitted) |
| `:add-cqs` | Add every station listed in Recent CQs to the `ANY/ANY` queue (key `+` in that pane) |
| `:del <CALL>` (aliases `rm`, `remove`) | Remove a callsign from the queue |
| `:up <CALL>` / `:down <CALL>` | Move a queued callsign up or down in priority |
| `:am [on\|off\|toggle\|clear]` (aliases `:answering`, `:answering-machine`) | Answering machine: status, on, off, toggle (key `W`), or clear; on/off is remembered by `:save` (`--no-answering-machine`) |
| `:view [auto\|slim\|full]` (alias `:layout`) | Choose the layout; with no argument, cycle. `slim` forces the phone layout at any width (`:save` to persist) |
| `:clear-activity` | Clear the Band Activity list |
| `:clear [BAND/MODE]` | Clear one `BAND/MODE` queue, or all queues if omitted |
| `:lever <DIR> [WEIGHT]` | Set a CQ directive lever weight (default `100`, e.g. `:lever DX 50`); it orders the queue only in sort `7:Lever` |
| `:lever-unqueued [on\|off]` | With the Lever sort, also call [unqueued lever matches](call-queue.md#unqueued-lever-matches) (default off) |
| `:unlever <DIR>` | Remove a CQ priority lever |
| `:queue-mode [pounce\|hunt]` | Set (or toggle) the queue calling mode; aliases `:pounce`, `:hunt`; `--queue-mode` |
| `:heard [on\|off\|clear]` (aliases `:heard-me`, `:heardme`) | Heard Me: status, start/stop the PSK Reporter MQTT subscription for your call, or clear the list; `:save` persists on/off; key `B` opens the screen |
| `:arm` / `:disarm` | Arm or disarm automatic queue replies |
| `:halt` | Immediately abort TX and clear active target; TX [stays halted](safety.md#halting) until you resume it |
| `:drop` | Drop active QSO and return to ARMED queue or CQ mode |
| `:skip` | Skip the active queued station and rotate |
| `:run [on\|off] [DIRECTIVE]` | [Run mode](call-queue.md#run-mode-activating): CQ loop on a held TX frequency (key `O`); directive `POTA` by default, `none` for plain CQ |
| `:activate <PARK\|off>` (alias `:park`) | Start or end a [POTA activation log](call-queue.md#activation-log) |
| `:act` | Open the [activation form](call-queue.md#activation-form) |
| `:cq-slot [even\|odd]` | Slot a new CQ or Run starts on (even by default) |
| `:event-upload [on\|off]` | Upload special event contacts to QRZ (off by default) |
| `:grid <GRID>` | Set your grid (`:save` to keep) |
| `:activate event <NAME> [CALL]` | Start a [special event](call-queue.md#special-events) log, optionally on the event's callsign, for example `:activate event W1AW W1AW/0KS` |
| `:cq-every <QSOS> <MIN>` / `:cq-every off` | [CQ at intervals](call-queue.md#cq-during-a-pileup) in Run mode (`0` turns one limit off, default 5 and 10) |
| `:manual [WORD]` (`:man`, `:help`) | Open the [in-app manual](keybindings.md#in-app-manual), at the first mention of `WORD` if given |
| `:cmd-history <N>` | How many commands `↑` can bring back (default 10, `0` = off) |
| `:run-timeout <MIN>` | Run stops after this long without a key press, finishing the contact in progress first (`0` = off, default 10) |
| `:am max <N\|unlimited>` / `:am order <NAME>` | [Answering machine size and order](call-queue.md#pileup-order-and-size) |
| `:collapse <NAME\|none>` | Collapse or open `activity`, `queue`, `answering`, `cqs`, `tx`, `waterfall` or `log` (key `z`) |
| `:cq [DIRECTIVE]` | Start calling CQ (optional directive, e.g. `:cq DX` or `:cq POTA`) |
| `:freq <Hz\|kHz\|MHz>` | QSY dial frequency (auto-detects MHz/kHz/Hz, e.g. `:freq 14.074` or `:freq 14074000`). A new band [clears the panes and queue](call-queue.md#changing-bands) |
| `:band <BAND>` | QSY to a band preset (e.g. `:band 40m`). [Clears the panes and queue](call-queue.md#changing-bands) |
| `:mode <ft8\|ft4>` | Switch digital mode (`ft8` or `ft4`) |
| `:tx-freq <HZ\|auto>` / `:rx-freq <HZ>` | Set TX or RX audio offset in Hz (`200..2800`), or `auto` for clear TX spot |
| `:clear-freq` (aliases `:rec-freq`, `:auto-tx`) | Jump TX audio offset to the recommended clearest frequency (refreshed once per slot) |
| `:invert-activity` (aliases `:flip-activity`, `:band-order`) | Flip Band Activity order (newest on top vs oldest on top) |
| `:tx-gain <GAIN>` | Set TX audio gain (`0.05..1.0`) |
| `:power [0..100]` (aliases `:drive`, `:pwr`) | Set radio RF power / drive % (or show current drive, TX watts, and SWR) |
| `:power +` / `:power -` | Raise or lower the drive by the power step; `:power +10` / `-3` change it by that much |
| `:power-step <1..50>` | Set the power step in percent (default 5), also used by the `-`/`+` keys |
| `:tx-turns <N>` (aliases `:max-attempts`, `:attempts`) | Set max TX attempts per QSO step before moving on (`0` = off) |
| `:silence-timeout <SEC>` | Set silence watchdog timeout in seconds (`0` = off) |
| `:cq-ttl <SEC>` | Set Recent CQ retention in seconds (`0` = never); keys `[` / `]` in the Recent CQs pane step 1m…1h/unlimited |
| `:qrz-key [KEY\|clear]` (aliases `:qrz-api-key`, `:qrz`) | Set, view (masked), or clear QRZ Logbook API key for auto-upload on QSO completion |
| `:psk [on\|off]` (alias `:pskreporter`) | Toggle PSK Reporter spotting of heard stations (`:save` to persist) |
| `:awards [a250 was dxcc grid wpx]` | Show or set the priority for the [Wanted sort](call-queue.md#wanted-awards) |
| `:sort FIRST THEN` | [Combine two sorts](call-queue.md#combining-two-sorts), for example `:sort final far` |
| `:sort [manual\|called-low\|called-high\|loud\|soft\|near\|far\|lever\|recent\|oldest\|final\|random\|wanted]` | Sort the Call Queue pane, which is also the calling order (or press `s` for the sort window); distance uses your `--grid` |
| `:bands [single\|multi]` | Queue view: only the current band and mode without tags, or all queues; key `b` in the Queue pane; `--single-band` |
| `:queue-max-calls <N>` | Remove a queued call after N calls without a QSO (0 = never); key `m` cycles Off/1/2/3/5/10 in the Queue pane; `--queue-max-calls` |
| `:queue-expire <SEC>` | Remove a queued call not heard for SEC seconds (0 = never); key `t` cycles Off/5m/10m/15m/30m/1h/2h/6h; `--queue-expire` |
| `:max-watts <W>` / `:max-swr <X>` | Set the TX safety limits (`0` = off; `:save` to persist) |
| `:swr [LIMIT]` | Show the SWR limit and step, or set the limit (same as `:max-swr`) |
| `:swr +` / `:swr -` | Raise or lower the SWR limit by the SWR step; `:swr +2` / `-02` change it by 0.2 / 0.02 ([details](safety.md#adjusting-the-swr-limit)) |
| `:swr-step <STEP>` | Set the SWR step: `2` or `.2` is 0.2, `02` or `.02` is 0.02 (default 0.1) |
| `:temp` | Show PA temperature, supply voltage and the temperature limit |
| `:temp <C>` / `:temp off` (alias `:max-temp`) | Set or clear the [temperature limit](safety.md#temperature-limit) (30–120 °C, off by default) |
| `:safety [reset]` | Show limits/lockout; `reset` (or key `T`) clears a safety lockout |
| `:hide-logged [on\|off]` | Hide stations already logged today (UTC day, per band) from Recent CQs; key `h` in that pane; `--hide-logged` / saved by `:save` |
| `:log` (alias `:logbook`) | Open the [logbook](logbook.md) |
| `:log new [NAME]` (alias `:log rotate`) | Move the current log to `logbooks/` and start a new one (default name: today's date) |
| `:log rename [NAME]` | Rename the current log (default name: the date it was created) |
| `:units [metric\|imperial]` (alias `:distance`) | Distances in km or miles; with no argument, switch (key `U`; `--units`) |
| `:save` | Save current preferences (call, power, band, mode, watchdogs, queue mode, layout, answering machine on/off) to config file |
| `:quit` (alias `exit`) | Exit `f8nt` |

Commands that change a setting only last for the session until you run `:save`.

[← Manual index](README.md)
