# Command center (two rigs)

`scripts/f8nt-center` runs two F8nt rigs from one screen, on one machine or two. You need `tmux` on each machine. The radios and F8nt are set up as usual; see [Radio setup](radio-setup.md).

## Set up

1. Build F8nt (`cargo build --release`) on each machine that has a radio.
2. Run `scripts/f8nt-center` once. It writes `~/.config/f8nt-center.conf` and stops.
3. Edit that file, then run `scripts/f8nt-center` again.

```bash
RIG1_NAME=FLEX

RIG2_NAME=FT710
RIG2_XDG=.config/f8nt-rig2
RIG2_ARGS="--radio hamlib --audio-in CODEC --audio-out CODEC"
RIG2_RIGCTLD="-m 1049 -r /dev/serial/by-id/YOUR-PORT-if00-port0 -s 38400"
```

| Setting | Meaning |
|---|---|
| `RIGn_NAME` | Name in the bottom bar. Leave `RIG2_NAME` empty to run one rig |
| `RIGn_HOST` | Empty for this machine, otherwise `user@host` |
| `RIGn_XDG` | Folder for that rig's settings and log. Empty uses the usual `~/.config/f8nt` |
| `RIGn_BIN` | Path to F8nt, if not in the usual place (`F8nt/target/release/f8nt` on another machine) |
| `RIGn_ARGS` | Extra F8nt options |
| `RIGn_RIGCTLD` | Options for `rigctld`, for Hamlib rigs |

Give the two rigs different `XDG` folders. A rig with a new folder opens the setup wizard the first time; finish it, then type `:save`.

Do not also run F8nt by hand for a rig the center runs: two copies would drive one radio.

## Use it

| Action | How |
|---|---|
| Start, or come back | `scripts/f8nt-center` |
| Switch rig | `Ctrl-g` then `1` or `2`, or tap its name in the bottom bar |
| **Halt both rigs** | `Ctrl-g` then `h`, or `scripts/f8nt-center halt` |
| Leave it running | `Ctrl-g` then `d` |
| See what is running | `scripts/f8nt-center status` |
| Shut down | `scripts/f8nt-center stop` |

Press `Ctrl-g`, let go, then press the second key. Every other key goes to F8nt.

**Leaving or closing the center does not stop transmitting.** Each F8nt keeps running until you `halt` or `stop`.

Halt is the same as pressing `H` on each rig: TX stops, the queue is disarmed and a Run ends. It reports each rig; `CHECK THE SCREEN` or `CANNOT REACH IT` means you must check that radio yourself.

If F8nt quits or fails to start, its window says so and waits for `Enter`. It never restarts by itself.

## A rig on another machine

Set `RIG2_HOST=user@host`, and set up an SSH key so no password is asked:

```bash
ssh-keygen -t ed25519        # once, if you have no key
ssh-copy-id user@host
```

On that machine, run `loginctl enable-linger` once, so F8nt and its sound keep running when you are not logged in there.

Losing the network only drops your view, and it comes back by itself. F8nt keeps running there.

## Safety

- **The rigs do not know about each other.** Both can transmit at once. Use separate, well separated or filtered antennas on different bands, or one rig can damage the other's receiver.
- **Halt cannot reach a machine that is off the network.** Keep another way to cut that radio's power.
- Do not close the sessions with `tmux kill-server` or by killing F8nt, which may leave a radio keyed. Use `stop`.
- Set power and SWR limits for each rig. A [Run](call-queue.md#run-mode-activating) pauses without key presses; an armed queue does not.
