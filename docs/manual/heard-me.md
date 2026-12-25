# Heard Me (who is hearing you)

The **Heard Me** screen lists every station that reports receiving *your* signal and plots them on a world map, similar to the "heard me" view in GridTracker. It is fed by the public [PSK Reporter MQTT feed](https://www.mqtt.pskreporter.info/).

Open it with **`B`** from the main screen; close it with `B`, `Esc` or `q`.

## Turning it on

Heard Me is **off by default** because it sends your callsign to a public service.

- Press `o` on the Heard Me screen, or run `:heard on`. `:heard off` stops it, `:heard clear` empties the list, and `:heard` shows the status.
- `--heard-me` starts a session with it on. `:save` remembers the on/off state (`heard_me` in `config.json`).
- It needs your callsign (`--call`). Your grid (`--grid`) is only used locally to compute distance and bearing.

**Privacy:** F8nt connects to `mqtt.pskreporter.info` on port 1883 (plain TCP, no login) and subscribes to `pskr/filter/v2/+/+/<YOURCALL>/#`. That topic, and the client id `F8nt-<YOURCALL>`, contain your callsign and are visible to the broker and to anyone on the network path. Your grid and email are never sent. The feed is run by volunteers with no availability guarantee; F8nt uses one connection, a narrow subscription, a 60 second keepalive and exponential reconnect backoff (5 s up to 2 min).

## The screen

- **Status line**: `LIVE` once the broker has accepted the subscription (otherwise the connection state; a silent connection is dropped and reconnected after about 2 minutes without a reply), how many stations are listed and how many reports arrived this session.
- **Band summary**: for the last 15 minutes, each band with the number of distinct stations hearing you and the farthest distance (for example `20M 12 rx/8200km`). A band with several reporters is open to you.
- **List** (newest first): reporting call, **state or country** (two-letter state for US stations, otherwise a three-letter country code), grid, SNR they measured, band, mode, distance (km or miles; `U` switches) and bearing from your grid, and age. In a narrow terminal the grid and mode columns are dropped.
- **State or country** is worked out from the reporter's grid square, using outlines built into F8nt from [Natural Earth](https://www.naturalearthdata.com/) (public domain). No lookup leaves your computer. A square that straddles a border, especially a 4-character one, can show the neighbour. `?` means the grid is nowhere near land.
- **Map**: a flat world map with a dot per station, colored by band, and `★ ME` at your grid. The selected station is marked `◉ CALL` and joined to you by a line. A line that would run across the map the long way is drawn the short way around the edge. Stations are placed at the center of their reported grid square, so positions are approximate (4-character grids are about 100 km wide).
- On wide terminals the list and map sit side by side; on phone-width terminals the map is above the list.

The highlight stays on its station as new reports arrive; on the top row it follows the newest report.

## Keys

| Key | Action |
|-----|--------|
| `j` / `k` or `Down` / `Up` | Select a station (the map follows) |
| `g` / `G` or `Home` / `End` | Jump to the newest / oldest report |
| `c` | Clear the list |
| `o` | Turn Heard Me on / off |
| `U` | Distances in km / miles |
| `B`, `Esc`, `q` | Close |

## What is kept

One row per reporting station, band and mode (the newest report replaces the older). Reports older than one hour are dropped, and at most 400 rows are kept. Duplicate reports are ignored using the feed's sequence number. Reports where the sender is not your callsign, and modes other than FT8 and FT4 (the feed also carries CW skimmer spots), are ignored. Receiver locators of 6 or 8 characters are shortened to 6.

## Limits

- The list only fills while Heard Me is on **and** you transmit; reports typically arrive within a minute or two.
- If your callsign has a suffix (for example `W1AW/4`), the `/` is sent as `.` in the topic, as the feed requires.
- Only the PSK Reporter feed is used. Skimmer-only or other networks are not shown.

[← Manual index](README.md)
