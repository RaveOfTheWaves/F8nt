# FlexRadio SmartSDR API Specification for F8nt (`f8nt-radio-flex`)

> **Scope:** Implementation-ready protocol specification for FlexRadio **FLEX-6000** and **FLEX-8000** series transceivers running **SmartSDR v2, v3, and v4**.
> Covers UDP discovery, TCP/IP control, slice tuning, PTT/power control, VITA-49 meter telemetry (`FWDPWR` / `SWR`), VITA-49 DAX RX/TX audio streaming, and FT8/FT4 digital-mode operational requirements.

---

## Architecture & Network Ports

| Channel | Transport | Direction | Port | Format |
| :--- | :--- | :--- | :--- | :--- |
| **Radio Discovery** | UDP Broadcast | Radio → Client | `4992` (dst) | VITA-49 Extension Data (`0xFFFF`) + ASCII `key=value` |
| **Control & Status** | TCP | Bidirectional | `4992` (radio) | Line-oriented UTF-8/ASCII (`\n`-delimited) |
| **VITA-49 RX Streams** (Meters, DAX RX) | UDP | Radio → Client | Ephemeral client port (registered via `client udpport <port>`) | VITA-49 big-endian packets (radio src port `4991`) |
| **VITA-49 TX Stream** (DAX TX) | UDP | Client → Radio | `4991` (radio dst) | VITA-49 big-endian packets (`0x03E3` float32 stereo) |

---

## 1. Radio Discovery (UDP Port 4992)

FlexRadio transceivers broadcast a VITA-49 discovery packet roughly once per second to `255.255.255.255:4992` (or subnet broadcast).

### Socket Setup
- Bind a UDP socket to `0.0.0.0:4992`.
- Set `SO_REUSEADDR` (and `SO_REUSEPORT` on Unix/macOS) so F8nt can coexist with SmartSDR, SmartSDR-CAT, DAX, or other third-party clients on the same host.

### VITA-49 Discovery Packet Wire Format (Big-Endian)

All multi-byte header fields are **big-endian** (network byte order).

| Byte Offset | Size | Field | Expected Value |
| :--- | :--- | :--- | :--- |
| `0..4` | 4 B | `header` | Packet Type = `3` (Ext Data w/ Stream ID), `C=1`, `T=0` → top byte `0x38`; lower 16 bits = total packet length in 32-bit words |
| `4..8` | 4 B | `stream_id` | `0x0000_0800` |
| `8..12` | 4 B | `class_id_h` | `0x0000_1C2D` (lower 24 bits = FlexRadio IEEE OUI `0x001C2D`) |
| `12..16` | 4 B | `class_id_l` | `0x534C_FFFF` (Info Class `0x534C` = `"SL"`, Packet Class `0xFFFF` = Discovery) |
| `16..20` | 4 B | `timestamp_int` | `u32` (often `0` if `TSI == 0`) |
| `20..24` | 4 B | `timestamp_frac_h` | `u32` (often `0` if `TSF == 0`) |
| `24..28` | 4 B | `timestamp_frac_l` | `u32` (often `0` if `TSF == 0`) |
| `28..N` | var | `payload` | ASCII `key=value` pairs separated by spaces, padded with `\0` to a 32-bit word boundary |

> **Parsing tip:** Compute the actual header length dynamically from the VITA-49 header flags (`C`, `TSI`, `TSF`) rather than assuming 28 bytes (see [Section 6.2](#62-vita-49-header-bit-layout)), then trim trailing `\0` bytes from the payload before splitting on ASCII whitespace.

### Discovery Payload Fields

Example payload (SmartSDR v3/v4):
```text
discovery_protocol_version=3.0.0.2 model=FLEX-6600 serial=1234-5678-6600-0123 version=3.8.19.35470 nickname=Shack_6600 callsign=K1ABC ip=192.168.1.50 port=4992 status=Available inuse_ip= inuse_host= max_licensed_version=v3 radio_license_id=00-1C-2D-05-12-34 requires_additional_license=0 fpc_mac= wan_connected=1 licensed_clients=2 available_clients=2 max_panadapters=4 available_panadapters=4 max_slices=4 available_slices=4 gui_client_ips=192.168.1.10 gui_client_hosts=SHACK-PC gui_client_programs=SmartSDR-Win gui_client_stations=Shack gui_client_handles=0x7CF647EE
```

| Key | Description |
| :--- | :--- |
| `ip` | Radio IPv4 address (e.g. `192.168.1.50`) |
| `port` | Radio TCP control port (default `4992`) |
| `model` | Hardware model (e.g. `FLEX-6400`, `FLEX-6600`, `FLEX-8400`, `FLEX-8600`) |
| `serial` | Unique immutable radio serial number (use as primary key for radio identity) |
| `version` | SmartSDR firmware version string (e.g. `3.8.19.35470`) |
| `nickname` / `name` | User-assigned station name (`nickname` in v2/v3/v4; `name` in older v1/v2). Spaces are encoded as `_` — replace `_` with `' '` for UI display |
| `callsign` | Station callsign configured in the radio |
| `status` | `Available` or `In_Use` (in MultiFLEX, stays `Available` while `available_clients > 0`) |
| `gui_client_stations` | Comma-separated station names of connected MultiFLEX GUI clients (v3/v4) |
| `gui_client_handles` | Comma-separated hex handles (`0x...`) matching `gui_client_stations` (v3/v4) |
| `gui_client_programs` | Comma-separated GUI program names (e.g. `SmartSDR-Win`, `Maestro`) |
| `gui_client_ips` | Comma-separated IP addresses of connected GUI clients |

---

## 2. TCP/IP Control Protocol (Port 4992)

Connect via TCP to `<radio_ip>:<port>` (default `4992`). All messages are UTF-8/ASCII lines terminated by `\n` (strip optional `\r`).

### 2.1 Initial Handshake

Immediately upon TCP connection (before the client sends anything), the radio sends two lines:

```text
V1.4.0.0
H12345678
```

1. **`V<version>`**: Protocol version (e.g. `V1.4.0.0`).
2. **`H<handle>`**: Client's session handle as an **8-digit uppercase hex** string (without `0x` prefix, e.g. `12345678` → `0x12345678`). Save this handle; the radio tags status messages originating from your client with it.

### 2.2 Frame Types

Every line on the TCP stream begins with a single-letter prefix:

| Prefix | Direction | Format | Meaning |
| :--- | :--- | :--- | :--- |
| **`C`** | Client → Radio | `C<seq>\|<command>\n` | Command with monotonically increasing unsigned integer sequence ID (`1, 2, 3, ...`). No spaces around `\|`. |
| **`R`** | Radio → Client | `R<seq>\|<hex_err>\|<msg>` | Command response matching `<seq>`. `<hex_err>` is a hex status code (`0` = success; non-zero e.g. `50000015` = error). `<msg>` is optional return data or error text. |
| **`S`** | Radio → Client | `S<handle>\|<object> <body...>` | Asynchronous state update pushed for subscribed objects. `<handle>` is `0` (radio-originated) or the originating client's 8-hex-digit handle. |
| **`M`** | Radio → Client | `M<msg_num>\|<text>` | Unsolicited radio message / warning / error (log at `info`/`warn`). |

> **Note on `R` parsing:** Split with `splitn(3, '|')` because `<msg>` itself may occasionally contain `|` or spaces. Always parse `<hex_err>` in base 16 (`u32::from_str_radix(err, 16)`): `0` means OK.

### 2.3 Client Registration & Subscriptions

After receiving `V...` and `H...`, bind a local UDP socket (`0.0.0.0:0`) for VITA-49 RX traffic and send the startup sequence:

```text
C1|client program F8nt
C2|client udpport <local_udp_port>
C3|sub client all
C4|sub slice all
C5|sub tx all
C6|sub meter all
C7|meter list
```

- **`client program F8nt`**: Registers application name with the radio.
- **`client udpport <port>`**: Tells the radio which local UDP port to send VITA-49 meter and DAX RX packets to.
- **`sub client all`**: Receives connected GUI client info (`client 0x<handle> connected ... client_id=<UUID> station=<name>`), needed for SmartSDR v3/v4 MultiFLEX `client bind`.
- **`sub slice all`**: Streams current state of all slices immediately and on every subsequent change.
- **`sub tx all`**: Streams `transmit` and `interlock` state immediately and on every change.
- **`sub meter all`**: Subscribes to meter metadata and VITA-49 meter UDP updates. *(Alternatively, issue `meter list` first and selectively subscribe via `sub meter <id>` for only `FWDPWR` and `SWR` to minimize UDP traffic.)*
- **Keepalive**: Send `C<seq>|ping` every 15–30 seconds if no other commands are sent, and treat a missed `R<seq>|0|` response (e.g. > 5 s timeout) as a dropped connection.

---

## 3. Slice Control (Frequency, Mode, DAX Channel)

FlexRadio receivers are called **slices**, indexed numerically (`0` = Slice A, `1` = Slice B, `2` = Slice C, etc.).

### 3.1 Commands

| Action | Command | Notes |
| :--- | :--- | :--- |
| List active slices | `slice list` | Returns `R<seq>\|0\|0 1` (space-separated indices) |
| Tune frequency | `slice tune <idx> <freq_MHz>` | **Frequency is in MHz**, formatted to 6 decimal places (1 Hz precision), e.g. `slice tune 0 14.074000`. Optional `autopan=0` prevents panadapter recentering. |
| Set mode & DAX | `slice set <idx> mode=DIGU dax=<ch>` | `mode=DIGU` for FT8/FT4; `dax=1..8` assigns DAX RX channel (`0` = off). |
| Set TX slice | `slice set <idx> tx=1` | Designates `<idx>` as the active transmit slice. |
| Set RX filter | `slice set <idx> filter_lo=100 filter_hi=3000` | Or `slice filter <idx> 100 3000` (Hz offset from dial in `DIGU`). For FT8/FT4, `100..3000` Hz (or `200..3000` Hz) covers the full 3 kHz waterfall cleanly. |

Example:
```text
C10|slice tune 0 14.074000
C11|slice set 0 mode=DIGU dax=1 tx=1
```

### 3.2 Parsing Slice Status Updates

```text
S7CF647EE|slice 0 in_use=1 sample_rate=24000 RF_frequency=14.074000 client_handle=0x7CF647EE index_letter=A rit_on=0 rit_freq=0 xit_on=0 xit_freq=0 rxant=ANT1 mode=DIGU wide=0 filter_lo=100 filter_hi=3000 step=100 step_list=1,10,50,100,500,1000,2000,3000 agc_mode=med agc_threshold=65 agc_off_level=10 pan=0x40000000 txant=ANT1 loopa=0 loopb=0 qsk=0 dax=1 dax_clients=1 lock=0 tx=1 active=1 audio_level=50 audio_pan=50 audio_mute=0 record=0 play=disabled record_time=0.0 anf=0 anf_level=0 nr=0 nr_level=0 nb=0 nb_level=50 wnb=0 wnb_level=0 apf=0 apf_level=0 squelch=1 squelch_level=20 diversity=0 diversity_parent=0 diversity_child=0 diversity_index=134217729 ant_list=ANT1,ANT2,RX_A,XVTA mode_list=LSB,USB,AM,CW,DIGL,DIGU,SAM,FM,NFM,DFM,RTTY
```

Key fields to parse on `slice <idx>`:
- **`RF_frequency`** *(f64, MHz)*: Convert to Hz via `(mhz * 1_000_000.0).round() as u64`. Also accept `frequency` defensively if seen.
- **`mode`** *(string)*: e.g. `DIGU`, `USB`, `LSB`, `CW`.
- **`dax`** *(u8)*: `0` = none, `1..=8` = assigned DAX RX channel.
- **`tx`** *(0 | 1)*: `1` if this slice is the active TX slice.
- **`in_use`** *(0 | 1)*: `0` means the slice was closed/deleted by a user.
- **`active`** *(0 | 1)*: `1` if this is the active/focused slice.
- **`filter_lo` / `filter_hi`** *(i32, Hz)*: Passband edges.
- **`client_handle`** *(hex string)*: Owner GUI client handle (relevant in MultiFLEX).

> **Incremental updates:** Subsequent `S` messages only include keys that **changed** (e.g. `S7CF647EE|slice 0 RF_frequency=7.074000`). Merge parsed keys into a per-slice state struct rather than replacing the whole struct.

---

## 4. Transmit Control & RF Power

### 4.1 Commands

| Action | Command | Notes |
| :--- | :--- | :--- |
| Key transmitter (PTT ON) | `xmit 1` | Requires a slice with `tx=1` and valid interlock state. |
| Unkey transmitter (PTT OFF) | `xmit 0` | Always send on TX end, abort, and graceful disconnect. |
| Set RF output power | `transmit set rfpower=<0..100>` | Integer `0..=100` (% of max power; equals Watts on 100 W radios). |
| Enable DAX TX input | `transmit set dax=1` | **Required for FT8/FT4** — switches modulator input to the DAX TX VITA-49 stream. |
| Set ATU tune power | `transmit set tunepower=<0..100>` | Optional; power used during `transmit tune 1`. |

Example:
```text
C20|transmit set dax=1
C21|transmit set rfpower=35
C22|xmit 1
...
C23|xmit 0
```

### 4.2 Parsing Transmit & Interlock Status Updates

#### `transmit` status
```text
S0|transmit freq=14.074000 rfpower=35 tunepower=10 am_carrier_level=100 compander=0 compander_level=70 dax=1 sb_monitor=0 mon_gain_cw=80 mon_gain_sb=80 mon_pan_cw=50 mon_pan_sb=50 met_in_rx=0 mic_selection=MIC mic_level=50 mic_boost=0 mic_bias=0 mic_acc=0 vox_enable=0 vox_level=50 vox_delay=0 speech_processor_enable=0 speech_processor_level=0 tx_slice_mode=DIGU tx_antenna=ANT1 tx_filter_changes_allowed=1 tx_in_waterfall=0 tx_rf_power_changes_allowed=1 tune=0 mox=0 inhibit=0
```

Key fields:
- `rfpower` (`u8`, `0..=100`)
- `tunepower` (`u8`, `0..=100`)
- `dax` (`0 | 1`)
- `mox` (`0 | 1`) — software PTT state
- `tune` (`0 | 1`) — ATU tune carrier state
- `inhibit` (`0 | 1`) — TX inhibited flag
- `freq` (`f64`, MHz) — active TX frequency
- `tx_slice_mode` (`string`) — active TX slice mode

#### `interlock` status
```text
S0|interlock state=RECEIVE reason= source= tx_client_handle=0x00000000 tx_allowed=1
```
- `state`: `RECEIVE`, `READY`, `NOT_READY`, `PTT_REQUESTED`, `AMP_WAIT`, `TRANSMITTING`, `UNKEY_REQUESTED`, `TIMEOUT`, `STUCK_INPUT`.
- `tx_allowed`: `1` if transmitting is permitted on the current TX slice frequency.
- Use `interlock state == "TRANSMITTING"` (or `transmit mox == 1`) as the authoritative live PTT indicator in the UI.

---

## 5. Live TX Power Out & SWR Telemetry (VITA-49 Meters)

### 5.1 Discovering Meter IDs (`meter list` & `S|meter`)

Meter IDs are **dynamic per radio / firmware / slice configuration** — never hardcode meter IDs! Always query `meter list` (or parse `S0|meter ...` after `sub meter all`).

#### Wire format of `meter list` response / status
Meter definitions are encoded as `#`-delimited tokens of the form `<id>.<attr>=<value>`:

```text
R7|0|1.src=COD-#1.num=0#1.nam=MICPEAK#1.low=-150.0#1.hi=20.0#1.desc=Signal strength of MIC output in CODEC#1.unit=dBFS#1.fps=40#16.src=TX-#16.num=1#16.nam=FWDPWR#16.low=0.0#16.hi=53.0#16.desc=RF Power Forward#16.unit=dBm#16.fps=20#18.src=TX-#18.num=3#18.nam=SWR#18.low=1.0#18.hi=999.0#18.desc=RF SWR#18.unit=SWR#18.fps=20#20.src=RAD#20.num=2#20.nam=PATEMP#20.low=0.0#20.hi=100.0#20.desc=PA Temperature#20.unit=degC#20.fps=1#
```

*(Async updates via `sub meter all` use the same `#`-delimited format: `S0|meter 16.src=TX-#16.num=1#16.nam=FWDPWR#...`. Note that a meter removal arrives as `S0|meter <id> removed`.)*

#### Parsing Algorithm
1. Split the payload on `'#'`.
2. For each non-empty token, split on `'.'` once → `(id_str, rest)`.
3. Parse `id: u16` from `id_str`, split `rest` on `'='` once → `(key, value)`.
4. Populate `HashMap<u16, MeterDef>` with fields:
   - `src`: source subsystem (`TX-`, `ALC`, `RAD`, `SLC`, `COD-`, `AMP`)
   - `num`: source-local channel/slice index (e.g. slice index for `src=SLC`)
   - `nam`: meter short name
   - `low`, `hi`: display range (`f32`)
   - `desc`: human description
   - `unit`: engineering unit string (`dBm`, `dBFS`, `dB`, `SWR`, `Volts`, `Amps`, `degC`, `degF`, `W`, `RPM`, `Percent`)
   - `fps`: update rate in frames/sec

#### Key Meters for F8nt
| Metric | `nam` | Typical `src` | Typical `unit` | Notes |
| :--- | :--- | :--- | :--- | :--- |
| **TX Forward Power** | `FWDPWR` (fallback `FWD`) | `TX-` (or `RAD` / `ALC`) | `dBm` | Range `0.0..53.0 dBm` (`50 dBm = 100 W`, `53 dBm = 200 W`). Match case-insensitively on `nam`. |
| **TX SWR** | `SWR` | `TX-` (or `RAD` / `ALC`) | `SWR` | Range `1.0..999.0`. |
| **TX Reflected Power** *(optional)* | `REFPWR` | `TX-` / `RAD` | `dBm` | Same dBm → W formula as `FWDPWR`. |
| **PA Temperature** *(optional)* | `PATEMP` | `RAD` | `degC` / `degF` | Useful for thermal warning during long FT8 sessions. |
| **Slice S-Meter** *(optional)* | `LEVEL` (or `S-METER`) | `SLC` (`num=<slice_idx>`) | `dBm` | RX signal strength. |

To minimize UDP overhead, after parsing `meter list` you may subscribe only to the discovered IDs:
```text
C8|sub meter 16
C9|sub meter 18
```
*(Or simply keep `sub meter all` — meter packets are tiny and low-rate.)*

### 5.2 VITA-49 Meter Packet Wire Format (`0x8002`)

Meter values arrive on the client's registered `client udpport` (from radio UDP port `4991`).

| Byte Offset | Size | Field | Value |
| :--- | :--- | :--- | :--- |
| `0..4` | 4 B | `header` | VITA-49 header (`packet_type = 3` Ext Data w/ Stream ID, `C=1`, `T=0` → top byte `0x38`; lower 16 bits = total 32-bit words) |
| `4..8` | 4 B | `stream_id` | `0x7000_0000` (Meter stream ID) |
| `8..12` | 4 B | `class_id_h` | `0x0000_1C2D` (OUI `0x001C2D`) |
| `12..16` | 4 B | `class_id_l` | `0x534C_8002` (Info Class `0x534C`, Packet Class Code **`0x8002`**) |
| `16..28` | 12 B | `timestamps` | Integer + Fractional timestamps (presence governed by `TSI`/`TSF` header bits) |
| `28..end` | `4 * N` B | `records` | Repeating 4-byte records: **`(meter_id: u16 BE, raw_value: i16 BE)`** |

Stop reading records at `min(packet.len(), packet_size_words * 4)` (minus 4 bytes if trailer bit `T == 1`).

### 5.3 Fixed-Point Conversion Formulas

FlexRadio encodes meter values as signed 16-bit fixed-point integers (`i16`). Apply the divisor matching the meter's `unit` field from `meter list` (exact FlexLib `Meter.cs` scaling):

| Meter `unit` | Fixed-Point Format | Formula |
| :--- | :--- | :--- |
| `dBm`, `dB`, `dBFS` | Q8.7 | `val = (raw as f32) / 128.0` |
| `SWR` | Q8.7 | `swr = (raw as f32) / 128.0` |
| `Volts`, `Amps` | Q7.8 | `val = (raw as f32) / 256.0` |
| `degC`, `degF` | Q9.6 | `val = (raw as f32) / 64.0` |
| `W` *(defensive fallback)* | Q8.7 | `watts = (raw as f32) / 128.0` |
| `RPM`, `Percent`, other | Integer | `val = raw as f32` |

#### Converting `FWDPWR` (`dBm`) to Watts
```rust
let dbm = (raw as f32) / 128.0;
let watts = if dbm <= 0.0 {
    0.0
} else {
    10.0_f32.powf((dbm - 30.0) / 10.0) // equivalently: 0.001 * 10^(dBm / 10)
};
```
Sanity check:
- `raw = 6400` → `6400 / 128.0 = 50.0 dBm` → `10^((50 - 30) / 10) = 100.0 W`
- `raw = 5120` → `5120 / 128.0 = 40.0 dBm` → `10^((40 - 30) / 10) = 10.0 W`
- `raw = 3840` → `3840 / 128.0 = 30.0 dBm` → `1.0 W`
- `SWR`: `raw = 192` → `192 / 128.0 = 1.50:1`

> **UI note:** While in receive (`interlock state != TRANSMITTING`), clamp displayed `tx_power_watts` to `0.0` (or hide/dim SWR) because `FWDPWR` noise floor can hover around small negative or low dBm values.

---

## 6. DAX RX & TX Audio Streaming (VITA-49 over UDP)

### 6.1 Creating & Removing Streams (TCP)

#### Creating DAX RX Stream (Radio → F8nt)
- **SmartSDR v3/v4 (canonical):**
  ```text
  C30|stream create type=dax_rx dax_channel=1
  ```
- **SmartSDR v2 (legacy fallback if v3 syntax returns non-zero error):**
  ```text
  C30|stream create dax=1
  ```
- **Response:**
  ```text
  R30|0|04000001
  ```
  Parse the third field as hex `u32` (strip optional `0x` prefix): `dax_rx_stream_id = 0x0400_0001`.
  Ensure the target slice is assigned to the same DAX channel (`slice set <idx> dax=1`). The radio immediately starts sending VITA-49 audio packets with `stream_id == 0x0400_0001` to your registered `client udpport`.

#### Creating DAX TX Stream (F8nt → Radio)
- **SmartSDR v3/v4 (canonical):**
  ```text
  C31|stream create type=dax_tx
  ```
- **SmartSDR v2 (legacy fallback):**
  ```text
  C31|stream create daxtx
  ```
- **Response:**
  ```text
  R31|0|84000000
  ```
  Parse as hex `u32`: `dax_tx_stream_id = 0x8400_0000`.
  Also ensure `transmit set dax=1` is enabled so the radio routes this stream into the transmitter modulator.

#### Removing Streams on Disconnect
Always tear down both streams before closing the TCP socket (so the radio doesn't wait for a timeout to reclaim DAX channels):
```text
C98|stream remove 0x04000001
C99|stream remove 0x84000000
```

### 6.2 VITA-49 Header Bit Layout

Every VITA-49 packet starts with a 32-bit big-endian header word (`w0`):

```text
 31  28 27 26 25 24 23 22 21 20 19     16 15                    0
+------+--+--+-----+-----+-----+---------+-----------------------+
| PType| C| T| Rsv | TSI | TSF | PktCnt  |  Packet Size (words)  |
+------+--+--+-----+-----+-----+---------+-----------------------+
```

| Bits | Field | Values |
| :--- | :--- | :--- |
| `31..28` | `packet_type` | `1` (`0b0001`) = IF Data w/ Stream ID (DAX Audio); `3` (`0b0011`) = Ext Data w/ Stream ID (Discovery, Meters) |
| `27` | `C` (Class ID present) | `1` → 8-byte Class ID (`class_id_h`, `class_id_l`) follows Stream ID |
| `26` | `T` (Trailer present) | `1` → 4-byte trailer at end of packet; `0` for FlexRadio DAX/Meters/Discovery |
| `25..24` | Reserved | `00` |
| `23..22` | `TSI` (Integer Timestamp) | `00` = None (0 B), `01`/`10`/`11` = Present (4 B) |
| `21..20` | `TSF` (Fractional Timestamp) | `00` = None (0 B), `01`/`10`/`11` = Present (8 B) |
| `19..16` | `packet_count` | 4-bit sequence counter (`0..=15`, wraps mod 16) |
| `15..0` | `packet_size` | Total packet length in **32-bit words** (multiply by 4 for byte length) |

Header byte length calculation for incoming packets:
```rust
let has_stream_id = matches!(packet_type, 1 | 3 | 4 | 5);
let has_class_id  = (w0 & (1 << 27)) != 0;
let has_trailer   = (w0 & (1 << 26)) != 0;
let has_tsi       = ((w0 >> 22) & 0x03) != 0;
let has_tsf       = ((w0 >> 20) & 0x03) != 0;

let mut offset = 4usize; // w0
if has_stream_id { offset += 4; }
if has_class_id  { offset += 8; }
if has_tsi       { offset += 4; }
if has_tsf       { offset += 8; }
let total_bytes   = ((w0 & 0xFFFF) as usize) * 4;
let payload_end   = total_bytes.saturating_sub(if has_trailer { 4 } else { 0 });
let payload       = &buf[offset..payload_end.min(buf.len())];
```

### 6.3 DAX Audio Payload Formats (`0x03E3` vs `0x0123`)

Both formats operate at **24,000 Hz** with OUI `0x001C2D` (`class_id_h = 0x0000_1C2D`) and Information Class `0x534C`:

| Packet Class Code (`class_id_l & 0xFFFF`) | `class_id_l` | Format | Sample Rate | Endianness | Typical Payload Size |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **`0x03E3`** (Standard DAX Audio) | `0x534C_03E3` | **Stereo `f32`** (interleaved `L, R`) | 24,000 Hz | **Big-Endian** | **128 stereo frames** = 256 `f32` = **1,024 bytes** (256 words) |
| **`0x0123`** (Reduced-BW DAX Audio) | `0x534C_0123` | **Mono `i16`** | 24,000 Hz | **Big-Endian** | 128 or 256 `i16` = 256 or 512 bytes (scale by `1.0 / 32768.0` to `f32`) |

- **RX decoding (`f8nt-radio-flex`)**: Support **both** `0x03E3` and `0x0123` on incoming packets matching `dax_rx_stream_id`!
  - For `0x03E3`: iterate chunks of 8 bytes (`L = f32::from_be_bytes`, `R = f32::from_be_bytes`), downmix to mono via `0.5 * (L + R)` (or take `L`; in `DIGU`, `L == R`).
  - For `0x0123`: iterate chunks of 2 bytes (`i16::from_be_bytes as f32 / 32768.0`).
  - Check `packet_count` (mod 16) to detect/log dropped UDP packets.

### 6.4 DAX TX Audio Packet Construction & Pacing

Send DAX TX packets over UDP to **`<radio_ip>:4991`** using PCC **`0x03E3`** (standard uncompressed 24 kHz stereo `f32` big-endian):

#### Fixed 1,052-Byte DAX TX Packet Layout (263 × 32-bit words)

| Byte Offset | Size | Value |
| :--- | :--- | :--- |
| `0..4` | 4 B | `header`: `(0x18 << 24) \| (0x00 << 16) \| ((pkt_cnt & 0x0F) << 16) \| 263` *(with `TSI=0, TSF=0` → 16-byte header + 1,024-byte payload = 260 words; OR include zeroed 12-byte timestamps with `TSI=1, TSF=1` / `0x18_50_0107` = 263 words — see note below)* |
| `4..8` | 4 B | `stream_id`: `dax_tx_stream_id` (big-endian `u32`, e.g. `0x8400_0000`) |
| `8..12` | 4 B | `class_id_h`: `0x0000_1C2D` |
| `12..16` | 4 B | `class_id_l`: `0x534C_03E3` |
| `16..20` | 4 B | `timestamp_int`: `0x0000_0000` *(if `TSI != 0`)* |
| `20..28` | 8 B | `timestamp_frac`: `0x0000_0000_0000_0000` *(if `TSF != 0`)* |
| `28..1052` | 1,024 B | 128 stereo frames: for each mono TX sample `s` at 24 kHz, write `s.to_be_bytes()` twice (`[L, R] = [s, s]`) |

> **Header timestamp convention for DAX TX:** FlexLib and `nDAX` emit the full **28-byte header** (`packet_size = 7 + 256 = 263` words = `0x0107`, with `TSI = 0b01` (UTC) and `TSF = 0b10` (Real-Time) or `TSI = 0b00, TSF = 0b00` with 16-byte header `260` words). Using the standard 28-byte header with `w0 = 0x1800_0107 | (0x01 << 22) | (0x02 << 20) | ((pkt_cnt & 0x0F) << 16)` (i.e. `0x1860_0107 | ((pkt_cnt & 0x0F) << 16)`) and zeroed timestamps (or current UTC seconds + picoseconds) matches SmartSDR/FlexLib's wire layout across v2/v3/v4.

#### Critical: Real-Time TX Pacing (24,000 Hz)
Each 128-frame packet represents:
$$\Delta t = \frac{128}{24{,}000\text{ Hz}} = 5.\overline{3}\text{ ms} \quad (187.5\text{ packets/sec})$$

- **Do NOT blast TX audio packets at full socket speed** — the radio's internal DAX TX ring buffer is small (a few tens of milliseconds) and will overflow/drop packets, corrupting FT8/FT4 GFSK phase!
- **Do NOT use naive `sleep(5ms)`** — `5.0 ms` vs `5.333 ms` drifts by 6.7% (~840 ms over a 12.64 s FT8 slot!).
- **Recommended Rust pacing loop:** Track an absolute deadline `t0 + Duration::from_nanos((frame_index * 1_000_000_000) / 24_000)` using `tokio::time::sleep_until` (or a dedicated thread with `std::time::Instant`).
- Pre-fill 2 packets (~10.7 ms) of silence or initial audio right after `xmit 1`, stream the modulated FT8/FT4 waveform, then send 2–3 packets of trailing zeros (~16 ms) before sending `xmit 0` so the final symbol isn't clipped by PTT release.

---

## 7. Gotchas & Practical Notes for FT8/FT4 Operation

1. **Always use `DIGU`, never `USB`:**
   `DIGU` bypasses the TX speech processor, TX equalizer, mic profile, and RX noise-blanker/ANF audio coloration, giving a flat 0–3 kHz digital passband.
2. **Always enable `transmit set dax=1`:**
   Without `dax=1` on the `transmit` object, `xmit 1` keys the rig using the physical microphone input (transmitting room audio or dead silence instead of your DAX TX packets).
3. **Ensure the target slice has `tx=1`:**
   In multi-slice setups, `xmit 1` transmits on whichever slice currently has `tx=1`. Verify or set `slice set <idx> tx=1` before transmitting.
4. **TX Audio Drive Level & ALC Headroom:**
   FlexRadio's DAX TX input expects floating-point samples in `[-1.0, 1.0]`. Keep FT8/FT4 peak amplitude around **`0.25` to `0.50`** (`-12` to `-6 dBFS`) so the radio's DAX TX level stays below `0 dBFS` clipping and ALC stays clean. Never exceed `1.0`.
5. **Exact 2:1 Resampling (24 kHz ↔ 12 kHz):**
   FlexRadio DAX runs at **24,000 Hz**; F8nt's FT8/FT4 modem runs at **12,000 Hz**.
   - **RX (24 kHz → 12 kHz):** Apply an anti-aliasing half-band low-pass FIR filter (cutoff ~4.8–5.2 kHz, stopband > 6 kHz) *before* decimating by 2. Naive drop-every-other-sample decimation will alias 6–12 kHz noise into the 0–6 kHz FT8 passband.
   - **TX (12 kHz → 24 kHz):** Insert zeros (2× upsample) and apply the same half-band low-pass FIR interpolation filter (gain ×2) to suppress the 12 kHz imaging alias before duplicating mono to stereo `(s, s)`.
6. **SmartSDR v3/v4 MultiFLEX (`client bind`):**
   When SmartSDR v3/v4 is running in MultiFLEX mode (multiple GUI clients like Maestro + SmartSDR-Win), non-GUI clients like F8nt **must bind** to the target GUI station's UUID before `xmit`, `transmit set`, or `stream create type=dax_tx` will route to the right station:
   ```text
   C4|client bind client_id=<GUI_CLIENT_UUID>
   ```
   Discover the `client_id` UUID from `S<handle>|client 0x<gui_handle> connected ... client_id=<UUID> station=<StationName>` (after `sub client all`). If only one GUI client is connected, auto-bind to it; if multiple are connected, let the user select the station name (matching `gui_client_stations`).
7. **Headless / No-GUI-Client Caveat:**
   FlexRadio firmware normally requires at least one connected GUI client (`SmartSDR`, `Maestro`, `SmartSDR for iOS/Mac`) to own slices and TX interlock. If no GUI client is connected, `slice list` will be empty and `xmit 1` will be rejected unless a client registers as a GUI client. Detect `slice list` empty and surface a clear status message in F8nt (e.g. *"Connect SmartSDR or Maestro to create a slice"*).
8. **Endianness Pitfall:**
   All VITA-49 headers, meter records (`0x8002`), standard DAX audio (`0x03E3` `f32`), and reduced-BW DAX audio (`0x0123` `i16`) are **big-endian**. *(Only DAX IQ streams `0x00E3`–`0x00E6`, which F8nt does not use, are little-endian.)*
9. **Graceful Disconnect & Safety:**
   On exit or error, always attempt `xmit 0` followed by `stream remove 0x<dax_rx_id>` and `stream remove 0x<dax_tx_id>` before closing the TCP stream.
