# Keybindings

Press `i` for this whole manual, full screen, or `?` for the one-page help (`Enter` there also opens the manual). See [In-app manual](#in-app-manual). Keys depend on which pane has focus (`Tab` / `Shift-Tab` cycle **Band Activity → FT8 Call Queue → Answering Machine (when callers wait) → Recent CQs → Active QSO & TX**).

## In-app manual

`i`, `:manual` or `Enter` from the `?` help. The pages are built into F8nt, so no network is needed. `:manual lever` opens at the first mention of a word.

| Key | Action |
|-----|--------|
| `↑` `↓` / `j` `k` | Move in the contents, or scroll a page |
| `Enter` | Open the highlighted page or section |
| `Space` / `b`, `PgDn` / `PgUp` | Next / previous screen |
| `←` `→` | Previous / next page |
| `/` then `Enter`, `n` | Search all pages, next match |
| `Esc` | Back to the contents, then close |
| `q` / `i` | Close |
| `H` | Halt TX, without leaving the manual |

## Quick keys

The keys you will use most. The sections below list everything.

| Key | Action |
|-----|--------|
| `?` / `:` | Help overlay / command bar |
| `Tab` / `Shift-Tab` | Cycle panes |
| `Enter` | Call the highlighted station |
| `→` / `←` | Add / remove from the queue (Recent CQs); add caller / target (Band Activity) |
| `a` / `+` | Manual add dialog / add all Recent CQs to the queue |
| `A` | Arm / disarm the call queue |
| `P` | Queue mode: **pounce** (reply on a fresh CQ) / **hunt** (keep calling queued stations) |
| `T` | Enable / disable TX |
| `H` / `Esc` | **Halt TX** immediately (`H` also disarms the queue) |
| `C` | Call CQ |
| `S` | Skip the current queue target |
| `B` | Heard Me: who is hearing you, list + map |
| `L` | Logbook: view, rename, start a new one |
| `W` | Answering machine on / off |
| `z` / `Z` | Collapse the focused pane (or open it) / open all |
| `O` | [Run mode](call-queue.md#run-mode-activating) on / off |
| `U` | Distances in km / miles |
| `V` | Layout: auto / slim / full |
| `F` | Show / hide the per-pane helper footers |

## Global

| Key | Action |
|-----|--------|
| `Tab` / `Shift-Tab` | Cycle focus between panes |
| `Up`/`Down` or `k`/`j` | Move selection within the focused pane |
| `V` | Cycle the layout: `auto` (slim below 80 columns) → `slim` (force phone layout) → `full`. Saved by `:save` |
| `F` | Show / hide the per-pane helper footers (Band Activity, Call Queue, Recent CQs); the main bottom bar always stays. Saved by `:save` |
| `g` / `G` (or `Home` / `End`) | Jump to the top / bottom row of the focused pane |
| `X` `X` (Band Activity) | Clear the Band Activity list (press twice to confirm) |
| `Enter` | Call the selected decode / Recent CQ / queued station **immediately** (a queued station must have been heard calling CQ), or select the active TX slot (`Tx1`–`Tx6`) |
| `a` | Open the **Add Call** modal (`Callsign`, `Note`, `Band`, `Mode`) to add a station by hand, in any pane |
| `Right` / `Left` | **Recent CQs:** add / remove the highlighted station. **Band Activity:** add the message's sender (caller) / add the station it was addressed to (target). See the pane sections |
| `A` | Toggle the call queue **ARMED** / **DISARMED** |
| `T` / `Space` | Toggle **TX Enable** (also clears a [safety lockout](safety.md)). Switching it off is a [halt](safety.md#halting) |
| `B` | Open the **Heard Me** list + map ([details](heard-me.md)) |
| `L` | Open the [logbook](logbook.md): view QSOs, rename the log, start a new one |
| `W` | Toggle the answering machine on/off (top bar shows `[AM]`, `[AM:n]` or `[AM OFF]`); `:save` persists it |
| `U` | Show distances in kilometres or miles (call queue and [Heard Me](heard-me.md), including while that screen is open). Saved by `:save` |
| `P` | Toggle the queue calling mode: **pounce** (reply on a fresh CQ) / **hunt** (keep calling queued stations). Saved by `:save` |
| `H` | **Halt TX** immediately and disarm the queue. TX [stays halted](safety.md#halting) until you resume it |
| `Esc` | **Halt TX** immediately and clear the active target; also [stays halted](safety.md#halting) |
| `C` | Start calling **CQ** (`Tx6`) |
| `S` | **Skip** the active queued target (sets a cooldown and rotates) |
| `d` | **Drop** the active QSO (back to the armed queue or CQ mode); when idle in the Queue pane, removes the selected entry |
| `M` | Toggle digital mode (`FT8` / `FT4`) |
| `E` | Toggle TX slot parity (`EVEN` / `ODD`). A new CQ or Run starts on even, or odd with `:cq-slot odd` |
| `f` | Toggle **Hold TX Freq** |
| `n` / `N` | Cycle max TX turns per QSO step (`1..5`, `Off`) |
| `<` / `>` | Nudge the TX audio offset (`-50 Hz` / `+50 Hz`) |
| `r` / `R` | Jump the TX offset to the recommended clearest frequency (`◇` on the waterfall). The recommendation is re-analyzed once per slot (every 15 s in FT8, 7.5 s in FT4), so it holds steady between slots |
| `-` / `+` | Step radio RF power / drive down or up by the power step (default `5%`, `:power-step`) |
| `:` | Open the bottom [command bar](commands.md) |
| `?` | Toggle the help overlay (`Esc`, `?`, or `q` closes) |
| `Q` / `Ctrl-C` | Drop PTT, save queue state, and quit |

## Call Queue pane

| Key | Action |
|-----|--------|
| `s` | Open the sort window (works from any pane). In it, `Tab` chooses a [second sort](call-queue.md#combining-two-sorts) and `x` drops it. The sort is **also the calling priority** ([diagram](call-queue.md#priority-and-sorting-at-a-glance)) |
| `0`–`9` | Pick a sort directly: `0` Manual, `1` Called↑, `2` Called↓, `3` Loud, `4` Soft, `5` Near, `6` Far, `7` Lever (CQ-directive weight), `8` Recent, `9` Oldest. `f` Final, `r` Random and `w` [Wanted](call-queue.md#wanted-awards) are picked in the [sort window](call-queue.md#sorting) |
| `b` | Single band (current band/mode only, no tags) or multi band view. Saved by `:save` |
| `x` / `Delete` | Remove the highlighted entry (works during an active QSO) |
| `X` (twice) | Clear the whole queue (any other key cancels) |
| `m` | Cycle "remove after N calls" (Off, 1, 2, 3, 5, 10) |
| `t` | Cycle "remove if unheard for…" (Off, 5m, 10m, 15m, 30m, 1h, 2h, 6h) |
| `[` / `K` and `]` / `J` | Move the entry up / down (only in `0:Manual` sort) |

## Band Activity pane

Moving the highlight off the newest line holds the view there while you read, so new decodes arrive out of sight. `g` returns to the newest (`G` if the list is set to read oldest first); it also returns by itself when you move to another pane, after 60 seconds without a key press, or once the highlighted line has aged out of the list.

| Key | Action |
|-----|--------|
| `Right` | Add the **caller** (the station that sent the highlighted message) to the queue. For a CQ, that is the CQing station |
| `Right` (Run mode) | Add the caller to the [answering machine](call-queue.md#adding-a-station-by-hand) instead |
| `Left` | Add the **target** (the station the message was addressed to) to the queue. A CQ has no target, so nothing is added |
| `Enter` | Reply to the highlighted station (or log/continue if the message is addressed to you) |

Stations already in the queue, and your own callsign, are never added twice.

## Collapsing panes

`z` folds the focused pane into a one-line bar, and the other panes take its space. `Tab` still reaches the bar; `z` or `Enter` opens it, and `Z` opens everything. The keys that act on a pane's list do nothing while it is collapsed, so nothing is deleted unseen.

The waterfall and event log cannot be focused: use `:collapse waterfall` or `:collapse log`. A collapsed waterfall becomes the one-row strip (the slim layout already shows that). `:save` remembers what is collapsed.

## Answering Machine pane

Visible while callers are waiting, and always in [Run mode](call-queue.md#run-mode-activating) (see [Answering machine](call-queue.md#answering-machine)). `o` picks the answering order from a list and `m` changes the size.

| Key | Action |
|-----|--------|
| `Enter` | Answer the highlighted caller now |
| `x` / `Delete` | Remove the highlighted caller |
| `X` `X` | Clear all waiting callers |

## Recent CQs pane (Heard in hunt mode)

In hunt mode (`P`) this pane is titled **Heard** and lists every station heard transmitting, not just CQs; switching between pounce and hunt clears it. The keys below are the same in both.

| Key | Action |
|-----|--------|
| `Right` | Add the highlighted CQ to the queue (no dialog) |
| `Left` | Remove the highlighted CQ from the queue |
| `+` | Add **all** listed CQs to the queue (also `:add-cqs`); skips queued and your own call, honors the hide-worked filter |
| `a` | Manual add dialog (as in every pane) |
| `h` | Hide / show stations already logged today (UTC day, per band) |
| `[` / `]` | Shorter / longer retention (1m, 2m, 5m, 10m, 15m, 30m, 1h, unlimited) |

[← Manual index](README.md)
