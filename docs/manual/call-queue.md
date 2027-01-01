# FT8 Call Queue

The call queue lets F8nt reply to the stations you want, hands-off, while you stay at the radio. It starts **disarmed**: nothing transmits until you arm it (`A`) and enable TX (`T`).

## How it picks stations

- **Per band / per mode queues**: `20M/FT8`, `40M/FT8`, `20M/FT4`, or the wildcard `ANY/ANY`. Add with `a` (manual dialog), the arrow keys in Recent CQs / Band Activity, or `:add CALL [--band B] [--mode M] [note]`.
- **CQ priority levers**: weight CQ directives, for example `:lever DX 50` or `:lever POTA 30`. A lever is a **sort key** (`7:Lever`): in that sort the queue is ordered by lever weight, highest first, then by position. In any other sort, levers do nothing. See [Sorting](#sorting).
- **Callback pickup**: if a station answers your call, F8nt stays with it until the QSO is logged.
- **Answering machine first**: stations calling *you* while you are busy are answered before any queue pick; see [Answering machine](#answering-machine).
- **Pounce / Hunt modes** (`P`, `:queue-mode pounce|hunt`, `--queue-mode`; saved by `:save`): in **pounce** (default) the armed queue replies only when a fresh CQ (heard in the last 45 s) from a queued station or lever match arrives. In **hunt** the queue also keeps calling queued stations whose CQ is still listed in Recent CQs, without waiting for a new CQ, working down the queue in order. In hunt mode the Recent CQs pane becomes **Heard**: it lists every station decoded *transmitting* (CQs and directed messages), not only CQs, so any queued station you hear can be called. Switching mode in either direction **clears the roster** so it rebuilds fresh. Hunt can only call stations heard on the current band and mode within the retention (`[`/`]`); stations never heard are skipped. The top bar shows a `[HUNT]` pill when hunting. Watchdogs, skip cooldown and the call-count/unheard removal rules apply in both modes.
- **Top-down priority**: the queue is called **in the order the pane shows it, top first**. The sort (press `s`) is the priority: `5:Near` calls the nearest station first, `1:Called↑` the least-called first, `3:Loud` the strongest first, and `0:Manual` your own order (`[` / `]` move entries). Entries across all queues that match the current band and mode are ranked as one list. There are no exceptions: levers are just the `7:Lever` sort.
- **Auto-pick** scores fresh CQs on the current band and mode that match a queued call or lever. Stations already worked today on that band are skipped unless `--call-b4` is set.

## Priority and sorting at a glance

The sort decides the **order** of the queue; calling walks that order from the top. This is the whole decision, run each time the sequencer is free:

```mermaid
flowchart TD
    A([Sequencer free, queue armed]) --> L{TX locked out?}
    L -- yes --> Z([Do nothing])
    L -- no --> AM{Answering machine has a caller?}
    AM -- yes --> ANS([Answer that caller first])
    AM -- no --> BUSY{In a QSO?}
    BUSY -- yes --> Z
    BUSY -- no --> ORD

    subgraph ORD [1. Build the calling order]
        direction TB
        S1["All queues, ordered by the active sort<br/>0 Manual, 1 Called up, 2 Called down,<br/>3 Loud, 4 Soft, 5 Near, 6 Far,<br/>7 Lever = lever weight, highest first,<br/>8 Recent, 9 Oldest,<br/>f Final = CQ or QSO wrapping up, r Random<br/>a second sort, if set, orders the ties"] --> S2["Keep entries whose queue matches<br/>the current band and mode"]
        S2 --> S3["Rank = position in that list<br/>top row = rank 1"]
    end

    ORD --> CAND

    subgraph CAND [2. Find eligible stations]
        direction TB
        C1["Each station in Recent CQs or Heard"] --> C2{"Right band and mode,<br/>not worked today<br/>unless call-b4,<br/>not in skip cooldown?"}
        C2 -- no --> C3([Ignore])
        C2 -- yes --> C4{"Heard in the last 45 s?"}
        C4 -- no --> C5{"Hunt mode and<br/>queued?"}
        C5 -- no --> C3
        C5 -- yes --> C6([Eligible])
        C4 -- yes --> C7{"Queued, or Lever sort with<br/>lever-unqueued on and a match?"}
        C7 -- no --> C3
        C7 -- yes --> C6
    end

    CAND --> TPICK(["Call the eligible station<br/>highest in the queue, rank 1 first"])

    TPICK --> GO
    GO(["Send Tx1 and count the attempt"])
```

Reading it:

- **Sort is priority.** Changing the sort reorders both the pane and the calling order. Stations with no known SNR or grid sort last.
- **Top-down means top among stations that are on the air.** If rank 1 is not being heard, rank 2 is called, and so on. Pounce only counts CQs heard in the last 45 seconds; Hunt also counts queued stations still on the roster.
- **Levers are a sort.** `7:Lever` orders the queue by lever weight (`:lever DX 50`), so a lever is no different from `5:Near` or `3:Loud`. They never jump the line in any other sort.
- **After a call**, the watchdogs, skip cooldown and the "remove after N calls" and "unheard" rules (see below) rotate to the next station.

## What the pane shows

Each row: `[band/mode] CALL (note) state-or-country [calls] SNR distance`. The calls count `[n]` is how many times you've called that station. SNR and grid come from the last time F8nt decoded it; distance is measured from your `--grid`, in kilometres or, after pressing `U`, miles (`:save` keeps the choice). The [state or country](#state-or-country) comes from the grid.

The bottom rows show the current sort (`s` opens the sort window), the removal rules, and the remove/clear keys.

## Single band and multi band

Press `b` in the Queue pane (or `:bands [single|multi]`) to switch views. **Multi** (default) lists every queued station with its `[band/mode]` tag. **Single** lists only entries for the current band and mode, including `ANY` ones, and drops the tags to save room, which helps in the slim layout.

In single view the pane title counts what is hidden (`3 on other bands`), and `X` twice clears only the entries you can see; `:clear` is unchanged. Calling is the same in both views, because the queue only ever calls stations that match your band and mode. `:save` remembers the view, and `--single-band` starts in single view.

## Changing bands

When the band changes, from `:band`, `:freq` or the radio's own dial, F8nt starts the panes fresh: Band Activity, the waterfall, Recent CQs / Heard, the answering machine and any QSO in progress are cleared, and TX is turned off (`T` enables it again). The queue is cleared too: only entries you added for the new band (`:add CALL --band 40m`) are kept, and `ANY` entries are removed. Removed calls are written to the event log file. As a safeguard, the queue is not cleared by a frequency change in the first 10 seconds after the radio connects, so starting F8nt with the radio on another band keeps your list. The logbook is never touched.

## Sorting

Press `s` from any pane to open the **sort window**. It lists every sort and marks the current one (or two, see [Combining two sorts](#combining-two-sorts)). Move with `j`/`k` or the arrows and press `Enter`, or press the sort's key; `Esc`, `q` or `s` closes it. With the Queue pane focused, `0`–`9` also pick a sort directly, and `:sort <name>` works anywhere. (`Shift+S` is different: it skips the current target.)

The sort is saved in your config by `:save`, and on exit if the config file already exists. `--queue-sort <name>` overrides it for one run.

| Key | Sort |
|-----|------|
| `0` | Manual (insertion order) |
| `1` / `2` | Times called, fewest / most first |
| `3` / `4` | Last SNR, loudest / softest first |
| `5` / `6` | Distance, nearest / farthest first |
| `7` | **Lever**: highest CQ-directive lever weight first (`:lever DX 50`), ties in queue order. A station's weight comes from the directive on its latest CQ (`CQ DX K1ABC` is `DX`); stations with no lever count as 0. By default only queued stations are called; see [Unqueued lever matches](#unqueued-lever-matches) |
| `8` | **Recent**: last heard soonest first |
| `9` | **Oldest**: last heard longest ago first |
| `f` (sort window) | **Final**: stations calling CQ first, then those whose QSO is wrapping up: `73`, `RR73`, `RRR`, R-report |
| `r` (sort window) | **Random**: shuffled order, worked top down, reshuffled after each pick |
| `w` (sort window) | **Wanted**: stations that would advance an award on the current band first; see [Wanted](#wanted-awards) |

### Wanted (awards)

The **Wanted** sort (`w` in the sort window, or `:sort wanted`) puts stations that would add something towards an award **on the band you are on** at the top. Each wanted station is marked in the queue:

| Mark | Name in `--awards` | Wanted when, on this band, you have not worked |
|------|------|------|
| `250` | `a250` | the `W1AW/` portable for that state (ARRL America250, 2026 only, not 60 m) |
| `ST` | `was` | that US state (Worked All States) |
| `DX` | `dxcc` | that country (DXCC) |
| `GR` | `grid` | that 4-character grid square |
| `PX` | `wpx` | that callsign prefix (off unless you add it) |

The default priority is `a250,was,dxcc,grid`; change it with `:awards was dxcc` or `--awards`, and keep it with `:save`. An earlier award outranks all the later ones together. The mark shows the highest one. `:awards` shows the list and how many queued stations are wanted. It combines with other sorts, for example `:sort wanted loud`.

What to expect:

- **Worked, not confirmed.** The log has no confirmation data.
- **Only these logs:** the active one and previous ones listed on the [logbook screen](logbook.md). Contacts logged elsewhere are not known, so they still show as wanted.
- **Estimates:** states and countries come from the grid square, which can be wrong near a border, and countries do not follow every DXCC entity rule. A station with no grid can't be judged, except `W1AW/` calls that name a state.

Check current rules with the award sponsor (for example [America250 WAS](https://www.arrl.org/america250-was)).

### Unqueued lever matches

With `7:Lever` as the first sort, F8nt can also call CQs that match a lever even though the station is **not** queued. This is **off by default**. Turn it on with `:lever-unqueued on` or `--lever-unqueued`, and keep it with `:save`.

When it is on, an unqueued match is called after queued stations of the same weight and before those with a lower weight, so it can go ahead of stations shown in the queue pane. It has no effect when Lever is only the second sort, or with any other sort.

### Combining two sorts

You can add a second sort that orders the stations the first one ties on. In `Final+Far`, stations calling CQ still come before those wrapping up a QSO, and the farthest is first within each group.

In the sort window, highlight the first sort and press `Tab`, which takes it and moves to **Then**; press `Enter` or the key of the second. `●` marks the first sort and `+` the second. `:sort final far` (or `final+far`) does the same, `--queue-sort final+far` sets it at start, and the queue pane shows `Final+Far`.

To go back to one sort, press `x` in the window to drop the second, or choose a single sort: a first-column pick, a digit in the Queue pane, or `:sort <name>`. `Manual` takes no second sort.

The second sort only matters when the first ties, so it works best after a sort with few distinct values:

| First | Example |
|-------|---------|
| Final | `Final+Far` |
| Called↑ | `Called↑+Loud` |
| Lever | `Lever+Far` |
| Recent (everyone decoded in one slot ties) | `Recent+Far` |

Distances rarely tie, so a second sort after `Near` or `Far` seldom changes anything.

Stations with no known SNR or grid always sort last (in the sorts that use them). While levers are set but the sort is not `7:Lever`, the pane title shows `(inactive: sort 7)`. The sort **is** the calling order (see Top-down priority above); only stations that are actually heard CQing on your band and mode are eligible at that moment, so a station lower down is called when those above it are not on the air.

Notes on the last four sorts:

- **Recent / Oldest** use the time F8nt last decoded the station. A station you added but have not heard yet counts as heard when you added it. These matter most in Hunt mode, since in Pounce all CQs from one slot were heard at the same time.
- **Final** looks only at a station's latest message, and the status expires after 2 minutes. It matters most in Hunt mode, because Pounce only answers fresh CQs.
- **Random** shows the order that will be used for the next pick and reshuffles right after it. Your highlighted entry stays selected when it moves.

## Removing entries

- **By hand**: `x` or `Delete` removes the highlighted entry; `X` twice clears the queue; `:del CALL` and `:clear [BAND/MODE]` also work.
- **After N calls** (`m`, `:queue-max-calls N`, `--queue-max-calls`): a station is removed once you've called it N times without a QSO. A call counts only when F8nt actually transmits to it. Stepping through the choices with `m` waits 3 seconds after the last press before removing anything.
- **If unheard** (`t`, `:queue-expire SEC`, `--queue-expire`): a station is removed if F8nt hasn't decoded anything from it for that long. Stepping through the choices with `t` waits 3 seconds after the last press before removing anything, so passing over a short value does no harm.
- The active target is never removed mid-attempt, and every automatic removal is written to the event log.
- A station is removed automatically when you log a QSO with it.
- **On a band change** the queue is cleared, except entries added for the new band; see [Changing bands](#changing-bands).

## Recent CQs pane (Heard in hunt mode)

Lists the CQs heard recently on this band and mode, newest first. The columns are call, [state or country](#state-or-country), **CQ directive** (POTA, DX, SOTA…), grid, SNR, audio frequency and age. The slim view drops the grid and shows the first three letters of the directive. Markers: `[Q]` already in your queue, `[B4]` already logged today (`Q` and `B4` without brackets in the slim view).

- **Heard roster (hunt mode)**: the pane is titled `Heard (n)` and lists every station decoded *transmitting* on this band and mode: CQs, and the sender of any directed message (grid, report, R-report, RR73, 73). The addressee of a message is not added, because we did not hear it transmit. A station first heard on a CQ keeps its directive (POTA, DX…); later messages only refresh its SNR, audio frequency, slot parity and age. Hunt uses this slot parity and frequency to call stations that never sent a CQ.
- **Clears on mode switch**: changing between pounce and hunt (`P`, `:hunt`, `:pounce`, `:queue-mode`) empties the roster so it rebuilds fresh from the next decodes. Repeating the current mode does nothing. Starting a session already in hunt mode begins empty anyway.
- Retention (`[` / `]`), `h` (hide logged today), `Right`/`Left`, `+` and `Enter` work the same on the Heard roster. Note that `Enter` calls a station even if it is busy in another QSO.
- `Right` adds the highlighted CQ to the queue; `Left` removes it. `a` opens the manual add dialog.
- `Enter` calls the highlighted station immediately.
- `h` hides stations already logged today. "Today" is the UTC day and resets at 00:00 UTC.
- `[` / `]` change how long CQs stay in the list (also `:cq-ttl SEC`, `--cq-ttl`).

## State or country

The queue and the Recent CQs / Heard panes show where each station is: the two-letter **state** for US stations, otherwise a three-letter **country** code (ISO 3166, for example `CAN`, `JPN`, `DEU`). It is worked out on your computer from the station's grid square, with the same outlines as [Heard Me](heard-me.md).

- It is blank until F8nt knows a grid for the station, for example a call you added by hand and haven't heard, or a station heard only in the middle of a contact. The Recent CQs / Heard pane borrows the grid from your queue entry when there is one.
- A grid square that straddles a border, especially a 4-character one, can show the neighbour.

## Watchdogs

- **TX turns** (`--tx-turns`, `n` key): max transmissions per QSO step before F8nt gives up and moves on. It first listens to the slot that could answer the last one.
- **Repeat limits:** your `RR73` or `73` is sent at most three times in a QSO, and a courtesy 73 at most three times per station.
- **Giving up twice:** after F8nt has given up on a station twice, it stops answering that station automatically for 10 minutes. You can still call it yourself.
- **Silence timeout** (`--silence-timeout`): drops the active station if nothing is heard from it for this long.
- A skipped or timed-out station gets a short cooldown before it can be picked again.

## Persistence

Queues, levers, worked-before history, and each entry's last SNR, grid and last-heard time are saved to the queue state file (`--state-file`) and restored on start.

Calling a station yourself or calling CQ takes over from the queue's current target. A queued station that calls you is picked up as your QSO only while TX is enabled.

[← Manual index](README.md)

## Run mode (activating)

For POTA and other activations, where you only call CQ. Press `O` or type `:run`. The top bar shows `[RUN]`.

F8nt calls `CQ POTA`, works whoever answers, logs the contact, then works anyone waiting on the [answering machine](#answering-machine) and goes back to CQ when nobody is left.

- **Simpler screen:** the Call Queue and Recent CQs / Heard panes are hidden, and the answering machine takes their place, even while nobody is waiting.
- **The queue is not called** during a Run. Its contents are kept.
- **The TX frequency and slot are held.** Run starts on the even slot, or odd with `:cq-slot odd` (`:save` to keep). Callers do not move you. Change them with `<` / `>`, `r`, `:tx-freq` or `E`.
- **Directive:** `POTA` by default. `:run SOTA` changes it and `:run on none` sends a plain `CQ`.
- `:save` keeps the directive and the frequency. Run itself is never saved, so F8nt does not start transmitting at launch.
- `Esc` or `T` pauses; `T` again resumes. `H`, `O`, `:run off`, a band change or a safety lockout ends the Run.
- **Operator watchdog:** after 10 minutes without a key press, Run stops. A contact already under way is finished first, or dropped when it runs out of TX turns (with unlimited turns, each step gets a single send, and a step already repeated stops at once). No new CQ or caller is started while the status line shows `STOPPING`, any key press calls the stop off, and 10 minutes is the most it will take. F8nt then stops transmitting, the status line shows `PAUSED` and a red pop-up says TX is disabled and how long it has been since your last key press. `T` resumes; `Enter` or `Esc` closes the pop-up and leaves TX off. The pop-up also reminds you how to change the limit. Change it with `:run-timeout <MINUTES>` (`0` = off).

### Status line

`RUN US-1234  7/10  18/h  wait 3  stop 9:12`: the park, contacts logged today (UTC) toward the 10 a POTA activation needs, the hourly rate, callers waiting, and the time left on the watchdog. The rate covers the Run so far, up to the last hour, and is never worked out over less than 10 minutes.

### Activation log

`:activate US-1234` starts a log for the park, named like `20261227-pota-US-1234.adi`. Every contact in it carries `MY_SIG` `POTA` and `MY_SIG_INFO` with the park, which is the file you upload to POTA.

- Your home log moves to the [logbook](logbook.md) archive, and `:activate off` puts it back and archives the activation log.
- Only contacts in the activation log count as worked, so stations you worked at home today can be worked again from the park.
- Set the site's grid in the [activation form](#activation-form) or with `:grid`. Activating does not start transmitting.
- The park comes from the log's file name, so it is still set after a restart. Keep `pota-US-1234` in the name if you rename it.
- One park per log. For a two-fer, check how POTA wants the second park submitted.

### Activation form

`:act` (or `:activate` with nothing after it) opens a form. If you have activated before, it first lists **New activation** and your earlier ones, newest first, with their contact counts. Choosing an earlier one carries on in its log: the park or event and its callsign are fixed, the other details are filled in from its last contact, and stations already in that log count as worked.

The form covers the whole set-up: park or special event, its reference or name, the event callsign, grid, state, county, rig and antenna. `Tab` or the arrows move between fields, `Space` switches between park and event, `Enter` starts it and `Esc` cancels.

While an activation runs, `:act` changes the grid and the other details. `:act off` ends it, and your home grid comes back.

State, county, rig and antenna are written only to activation logs, as `MY_STATE`, `MY_CNTY`, `MY_RIG` and `MY_ANTENNA`. The form remembers them, so check them when you move. Every contact, activating or not, records the measured power as `TX_PWR`, and the comment shows watts and drive (`PWR 25W 25%`).

### Special events

`:activate event ROUTE66` starts a log for an event, such as `20261227-event-ROUTE66.adi`, with `MY_SIG` set to the event's name. Add the event callsign if it has one: `:activate event ROUTE66 W6A`. `:activate off` ends it, as for a park.

Each contact's comment ends with the operator and grid, for example `Sent: -07 Rcvd: -12 | F8NT | PWR 25W 25% | OP N0TRG | GRID EM28`.

**Special event contacts are not uploaded to QRZ** by default; they stay in the event log. `:event-upload on` (then `:save`) uploads those made under your own call as they are logged. It does not send contacts logged while it was off. Park activations upload as usual.

The event Run calls a plain `CQ`; `:run XYZ` adds a directive of up to 4 letters. The status line shows the contacts in the event's log.

With an event callsign:

- **F8nt transmits as that call.** It stops TX when the call changes; press `O` to start the Run. The log name carries the call, so it is still in use after a restart until you `:activate off`.
- **With a 1x1 call (like `W6A`), your own call is sent for you** as `DE <your call>`, first thing and then about every 45 to 55 minutes while you transmit. US rules ([47 CFR 97.119(d)](https://www.law.cornell.edu/cfr/text/47/97.119)) require it at least hourly with a 1x1 call.
- Records carry the event call as `STATION_CALLSIGN` and yours as `OPERATOR`.
- **Nothing is uploaded to QRZ**, even with `:event-upload on`, and these contacts do not count toward your awards. Upload the event log wherever the event wants it.
- Accepted calls are standard ones (`W6A`, `K0ABC`) and stroke calls with a standard call on one side, up to 11 characters (`W1AW/0KS`, `VE3/W1AW`). Other long forms are refused.

**Stroke calls** such as `W1AW/0KS` work differently on the air:

- The CQ is sent as `CQ W1AW/0KS`, with no grid and no directive; FT8 has no room for them.
- Reports carry your call in a short coded form that the other station reads because they heard your CQ. The closing `RR73` or `73` sends it in full again.
- Some programs answer without a grid; F8nt treats that as a call.

## Answering machine

Stations that call **you** (a grid, report or R-report addressed to your callsign) while you are busy, or while TX is locked out, are no longer ignored. They are parked on the **answering machine**, which has priority over the call queue:

- When the sequencer is free it answers the waiting caller **before** it picks anything from the queue. By default the caller heard most recently goes first, then the one who has called most often; see [pileup order](#pileup-order-and-size). The QSO resumes at the right step for their message.
- The pane appears (magenta, `☎ Answering Machine`) only while someone is waiting: between the Call Queue and Recent CQs in the full layout, and to the right of the Active QSO block in the slim phone layout (with compact rows). Each row shows the call, what they sent, SNR, how many times they called (`x3`) and how long ago.
- A waiting caller has top priority. If F8nt is calling a queued station that has not answered, it leaves that call after the current turn and answers the caller. A QSO already under way is finished first.
- If answering a caller runs out of TX turns (`n`) without a reply, they go back on the machine marked `tried`, and F8nt answers again only once they call again.
- A caller who stays silent for 5 minutes is dropped. Closing messages (`RR73`, `RRR`, `73`) never go on the machine, and stations you have already worked today on this band are skipped. It keeps 12 callers by default; see [pileup order and size](#pileup-order-and-size).
- **On/off is remembered**: switch it with `W` or `:am on|off`, then `:save` writes `no_answering_machine` to `config.json`, so the choice survives a restart. `--no-answering-machine` starts a session with it off. Callers waiting in the pane are never saved.
- While TX is [halted](safety.md#halting), callers wait here and are not answered.
- A current QSO is never interrupted automatically. To jump the line yourself, focus the pane (`Tab`) and press `Enter`.

### Stations calling again

A station that calls you again within 10 minutes of being logged on the same band and mode probably missed your `RR73`. It is answered again, or listed on the answering machine as `Again`, so the exchange can finish on their side. No second log entry is made. After 10 minutes the answering machine leaves out stations already worked that day.

### Adding a station by hand

In Run mode, the right arrow on a Band Activity line puts the sending station on the answering machine. It takes its turn in the usual order. A station already worked that UTC day on this band is marked `B4`: it is answered, but not logged again.

### CQ during a pileup

With callers always waiting, Run would otherwise never get back to `CQ`, and stations watching for CQs would not know you are on. So after **5 QSOs or 10 minutes** without one, whichever comes first, Run sends a `CQ`, listens for one slot, then returns to the answering machine. It never interrupts a QSO.

Anyone who answers that `CQ` joins the answering machine and is taken in its order, so callers already waiting are not bumped (with the `recent` order the newest caller still goes first; use `first` for strict turns).

The status line counts down to it, for example `CQ 3q/6:10`. Change it with `:cq-every <QSOS> <MINUTES>` (`0` turns one limit off, `:cq-every off` both), then `:save`.

### Pileup order and size

`o` in the pane opens a list to choose who is answered first: move with the arrows or `j`/`k` and press `Enter`, or press its number. `Esc` cancels. `:am order <NAME>` does the same. The pane lists callers in that order, and its title names it.

| Order | Answers first |
|---|---|
| `recent` | heard most recently (default) |
| `first` | waiting longest |
| `loud` / `weak` | strongest / weakest signal |
| `far` | farthest from your grid |

In every order but `recent`, stations still calling (heard in the last 35 s) go before ones that stopped, and those who have called three or more times go ahead of the rest.

`m` in the pane steps the size through 12, 25, 50, 100 and unlimited. `:am max <N|unlimited>` sets any number. When it is full, the caller heard longest ago is dropped. The 5-minute silence limit still applies. `:save` keeps the order and size.

| Key / command | Action |
|---|---|
| `Enter` (in the pane) | Answer the highlighted caller now, replacing the current QSO |
| `x` / `Delete` | Remove the highlighted caller |
| `X` `X` | Clear the machine |
| `:am [on\|off\|toggle\|clear]` | Show status, switch it on or off (off clears it; `:save` remembers the on/off state), or clear it. Key `W` toggles it from any pane; the top bar shows `[AM]` (on), `[AM:n]` (n callers waiting) or `[AM OFF]` |
