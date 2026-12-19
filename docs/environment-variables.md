# Configuration & Environment Variables

This document is the single reference for every option that the open‑source
RustDesk server binaries (`hbbs`, `hbbr`) understand: command‑line flags,
environment variables, and configuration files.

> **TL;DR** — For most people the command‑line flags shown by `hbbs --help` /
> `hbbr --help` are all you need. Environment variables are an alternative way to
> set the same options, plus a handful of extra tuning knobs that have no flag.

---

## How configuration is loaded

Both servers read their configuration from the following sources. For
**`hbbs`** the order of precedence, from highest to lowest, is:

1. **Command‑line flag** (e.g. `-p 21116`, `-k mykey`)
2. **`--config <file>`** — an INI file passed with `-c`/`--config`
3. **`.env`** — an INI file named `.env` in the working directory
4. **Inherited process environment** — variables exported before launch

A value set by a higher source overrides the same value from a lower one. Under
the hood every source is turned into a process environment variable, and the
code then reads that variable — so "flag", "config file" and "env var" are just
three ways to set the same thing.

For **`hbbr`** the precedence is: **flag** (`-b`, `-p`, `-k`) → **`.env`** →
**inherited environment**.

`RUST_LOG` is an exception to these rules. Both binaries initialize logging
before loading `.env` (or `hbbs`'s `--config` file), so `RUST_LOG` must be set
in the inherited process environment.

---

## `hbbs` — ID / rendezvous server

| Variable | CLI flag | Default | Description |
|---|---|---|---|
| `KEY` | `-k`, `--key` | `-` | Public key clients must use, a base64 secret key, or `-` / `_` to load or generate a key pair (`id_ed25519`, `id_ed25519.pub`). `-` and `_` have the same behavior, so explicitly passing `-k _` to `hbbs` is unnecessary. An explicitly empty value disables key validation; see [Keys](#keys-and-encryption). |
| `ADMIN_PORT` 🅴 | *(none)* | *(disabled)* | When set to a port number (e.g. `21120`), `hbbs` also serves an authenticated web management API on that port. Requires `ADMIN_API_KEY`; without it the API is disabled. See [Web management API](#web-management-api). |
| `ADMIN_API_KEY` 🅴 | *(none)* | *(empty)* | Bearer token required on every request to the web management API (`Authorization: Bearer <key>`). Must be set when `ADMIN_PORT` is used; otherwise the API stays disabled. |
| `ADMIN_BIND` 🅴 | *(none)* | `127.0.0.1` | Local address the admin API binds to. Defaults to localhost so the API is not network-reachable; set to `0.0.0.0` (or a specific interface) to expose it deliberately. |
| `ADMIN_TLS_CERT` / `ADMIN_TLS_KEY` 🅴 | *(none)* | *(none)* | Paths to a PEM certificate and PKCS#8 private key. When both are set, the admin API serves HTTPS instead of HTTP. |
| `ADMIN_RELAY_PORT` 🅴 | *(none)* | `ADMIN_PORT + 1` | Port of hbbr's internal session API. hbbs uses the same value to proxy `/api/sessions`; set it on both processes (or rely on `ADMIN_PORT` being shared, in which case both derive `ADMIN_PORT + 1`). |
| `RELAY_ADMIN_URL` 🅴 | *(none)* | `http://127.0.0.1:<ADMIN_RELAY_PORT>` | Override for the hbbr session API URL that hbbs proxies to. Use e.g. `http://hbbr:21121` when hbbr runs in another container or host. |
| `CONN_RATE_LIMIT` 🅴 | *(none)* | `120` | Maximum new TCP/WS connections accepted from one IP per `CONN_RATE_WINDOW_SECS`; excess connections are dropped. `0` disables rate limiting. Applies to non-loopback clients. |
| `CONN_RATE_WINDOW_SECS` 🅴 | *(none)* | `60` | Sliding window, in seconds, for `CONN_RATE_LIMIT`. |
| `WATCHDOG_TIMEOUT_SECS` 🅴 | *(none)* | `60` | Seconds without IO-loop progress before `hbbs` exits so its supervisor (systemd `Restart=always`, docker `restart`, s6) can restart it. Set to `0` to disable the watchdog. |
| `BIND` | `-b`, `--bind` | all interfaces | **Available since 1.1.17.** Local IPv4 or IPv6 address on which all `hbbs` TCP, UDP, and WebSocket listeners bind. This does not change the addresses advertised to clients. Supported by `--config`, `.env`, and the inherited environment. |
| `PORT` | `-p`, `--port` | `21116` | Main TCP/UDP listening port. `hbbs` also binds `PORT-1` (NAT type test) and `PORT+2` (WebSocket). |
| `RELAY-SERVERS` | `-r`, `--relay-servers` | *(empty)* | Optional relay server override handed to clients, as comma-separated `host` or `host:port` values. Leave empty when `hbbr` uses the same address as `hbbs` and the standard port `21117`; clients derive it automatically. Set this only when the relay uses a different IP/hostname or a non-standard port. |
| `RMEM` | `-M`, `--rmem` | `0` (system default) | UDP receive‑buffer size in bytes. Raise the OS limit first: `sudo sysctl -w net.core.rmem_max=52428800`. |
| *(config file)* | `-c`, `--config` | *(none)* | Path to an extra INI config file (see precedence above). |
| `TEST_HBBS` 🅴 | *(none)* | *(auto)* | UDP self‑test target checked at start‑up. Set to `no` to skip the check (useful behind some NATs/proxies), or to an explicit `host:port`. |
| `ALWAYS_USE_RELAY` 🅴 | *(none)* | `N` | `Y` forces every session through a relay (disables direct/hole‑punched connections). At runtime, send `always-use-relay Y` or `always-use-relay N` to the `hbbs` [loopback console](#runtime-console). |
| `DB_URL` 🅴 | *(none)* | `./db_v2.sqlite3` | Path/URL of the SQLite database file. See [Database](#database). |
| `MAX_DATABASE_CONNECTIONS` 🅴 | *(none)* | `1` | Size of the SQLite connection pool. |
| `MAX_PUNCH_REQUESTS` 🅴 | *(none)* | `100000` | Number of punch-request records kept in memory for the `punch-requests` [console](#runtime-console) command; the oldest is dropped when full. `0` disables recording. |
| `MAX_MESSAGE_KB` 🅴 | *(none)* | `64` | Largest message, in KiB, that `hbbs` accepts on its TCP and WebSocket listeners; a connection that sends a bigger one is dropped. Capped at `65536`. The default fits an online-status query for about 5000 standard 9–10 digit IDs, fewer with long custom IDs; a client whose query is too big shows no online status. |

🅴 = set through the inherited process environment.

> `PORT_FOR_API` / `KEY_FOR_API` are only used by RustDesk Server **Pro** and its
> API; they have no effect in the open‑source server.

---

## `hbbr` — relay server

| Variable | CLI flag | Default | Description |
|---|---|---|---|
| `KEY` | `-k`, `--key` | *(empty)* | The empty default intentionally disables relay key validation, avoiding key-pair setup and mismatch failures. To enable relay key validation, use the same non-empty key as `hbbs`; `-` / `_` have the same behavior and load or generate a key pair. An empty key allows clients without a matching key to use the relay, so choose this tradeoff deliberately on an exposed server. |
| `BIND` | `-b`, `--bind` | all interfaces | **Available since 1.1.17.** Local IPv4 or IPv6 address on which the relay TCP and WebSocket listeners bind. Supported by `.env` and the inherited environment; `hbbr` does not support `--config`. |
| `PORT` | `-p`, `--port` | `21117` | Relay listening port. `hbbr` also binds `PORT+2` for WebSocket relay. **Note:** when set via the `PORT` env var (not `-p`), `hbbr` listens on `PORT + 1`, so a shared `PORT=21116` makes `hbbs`=21116 and `hbbr`=21117. |
| `RELAY_QUOTA_MB` 🅴 | *(none)* | `0` (unlimited) | Per-IP cumulative relayed-data quota in MB. Once an IP's cumulative usage reaches the quota, new relay requests from that IP are refused and active relays are closed; usage persists in memory until `reset-usage` / restart. |
| `CONN_RATE_LIMIT` 🅴 | *(none)* | `120` | Maximum new relay connections accepted from one IP per `CONN_RATE_WINDOW_SECS`; excess connections are dropped. `0` disables rate limiting. |
| `CONN_RATE_WINDOW_SECS` 🅴 | *(none)* | `60` | Sliding window, in seconds, for `CONN_RATE_LIMIT`. |
| `ADMIN_PORT` 🅴 | *(none)* | *(disabled)* | When set together with `ADMIN_API_KEY`, hbbr serves its internal session API on `ADMIN_PORT + 1` (unless `ADMIN_RELAY_PORT` is set). Share the same `ADMIN_PORT`/`ADMIN_API_KEY` with hbbs so its admin API can proxy sessions. |
| `ADMIN_API_KEY` 🅴 | *(none)* | *(empty)* | Bearer token for hbbr's internal session API. Must match hbbs's `ADMIN_API_KEY`. |
| `ADMIN_RELAY_PORT` 🅴 | *(none)* | `ADMIN_PORT + 1` | Explicit port for hbbr's internal session API. Overrides the `ADMIN_PORT + 1` derivation. |
| `ADMIN_RELAY_BIND` 🅴 | *(none)* | `127.0.0.1` | Local address hbbr's internal session API binds to. Keep loopback unless hbbs runs on another host/container. |

### Relay bandwidth / QoS

These have no CLI flag and can also be changed through the `hbbr`
[loopback console](#runtime-console) (`tb`, `sb`, `ls`, `dt`, `t`, …; send `h`
for help).

| Variable | Default | Unit | Description |
|---|---|---|---|
| `SINGLE_BANDWIDTH` | `128` | Mb/s | Normal maximum bandwidth for each relay connection. |
| `TOTAL_BANDWIDTH` | `1024` | Mb/s | Aggregate bandwidth cap shared by all relay connections. |
| `LIMIT_SPEED` | `32` | Mb/s | Per-connection cap applied after a connection is downgraded, and to IPs in `blacklist.txt`. |
| `DOWNGRADE_THRESHOLD` | `0.66` | ratio (0–1) | Fraction of `SINGLE_BANDWIDTH` that a connection's lifetime-average throughput must exceed to trigger downgrade. |
| `DOWNGRADE_START_CHECK` | `1800` | seconds | Delay before a connection becomes eligible for the lifetime-average downgrade check. |

Downgrade is decided independently for each connection; it does **not** check
aggregate relay congestion. After `DOWNGRADE_START_CHECK`, a connection is
capped to `LIMIT_SPEED` once its average throughput since it started exceeds
`SINGLE_BANDWIDTH * DOWNGRADE_THRESHOLD`. A lone transfer can therefore be
downgraded even when the relay is otherwise idle. `TOTAL_BANDWIDTH` is a
separate aggregate cap.

These may also be placed in `.env` using the uppercase spellings shown above
(e.g. `SINGLE_BANDWIDTH=256`).

### Blocklists / blacklists (files, not env vars)

`hbbr` reads two optional files from its working directory at start‑up:

* **`blacklist.txt`** — IPs that are **bandwidth‑limited** (one IP per line;
  anything after the first space on a line is ignored).
* **`blocklist.txt`** — IPs that are **refused** outright.

Both can also be edited live through the `hbbr` loopback console (`ba`/`br`,
`Ba`/`Br`).

### Runtime console

The runtime consoles are TCP command transports built into the services; they
are not `rustdesk-utils` commands or interactive standard-input consoles. A
connection from a loopback address is treated as a single console command:

```bash
# hbbs: toggle forced relay on PORT-1 (21115 by default)
printf 'always-use-relay Y' | nc 127.0.0.1 21115

# hbbr: list commands on its relay PORT (21117 by default)
printf 'h' | nc 127.0.0.1 21117
```

Use the corresponding configured ports if you changed `PORT`.

The `hbbr` console also exposes AAA/quota commands:

```bash
# Show current per-IP quota in MB, or set it at runtime (0 = unlimited).
printf 'quota' | nc 127.0.0.1 21117
printf 'quota 500' | nc 127.0.0.1 21117

# Show cumulative relayed bytes per IP, and reset one or all counters.
printf 'ip-usage' | nc 127.0.0.1 21117
printf 'reset-usage 203.0.113.7' | nc 127.0.0.1 21117
printf 'reset-usage all' | nc 127.0.0.1 21117
```

---

## Web management API

When `ADMIN_PORT` and `ADMIN_API_KEY` are set, `hbbs` exposes a small read/write
management HTTP API on the configured port. Every request must carry:

```
Authorization: Bearer <ADMIN_API_KEY>
```

### Endpoints

| Method | Path | Purpose |
|--------|------|---------|
| `GET` | `/api/peers` | List all peers currently in memory (id, IP, online state, seconds since last registration). |
| `GET` | `/api/peers/:id` | Show one peer by id (`404` when unknown). |
| `GET` | `/api/sessions` | List active relay sessions with both legs (`id_a`, `id_b`, `client_a`, `client_b` as `ip:port`), `uuid`, `started_at`, `duration_secs`, and relayed `bytes`. Returns `502` if hbbr's session API is unreachable. |
| `POST` | `/api/sessions/:uuid/terminate` | Terminate an active relay session; returns `200` with `{"terminated": true, "uuid": ...}`, `404` when unknown, `400` for an invalid uuid. |
| `GET` | `/api/config` | Return configured relay servers and the `always-use-relay` flag. |
| `POST` | `/api/config/always-use-relay` | JSON body `{"enabled": true|false}` to force all sessions through the relay at runtime. |

Example:

```bash
# Start hbbs with the management API on port 21120.
ADMIN_PORT=21120 ADMIN_API_KEY=supersecret hbbs

# List peers.
curl -H 'Authorization: Bearer supersecret' http://127.0.0.1:21120/api/peers

# Force every session through the relay.
curl -X POST -H 'Authorization: Bearer supersecret' \
  -H 'Content-Type: application/json' \
  -d '{"enabled": true}' http://127.0.0.1:21120/api/config/always-use-relay

# List active relay sessions (which IPs are paired).
curl -H 'Authorization: Bearer supersecret' http://127.0.0.1:21120/api/sessions

# Terminate a session by uuid.
curl -X POST -H 'Authorization: Bearer supersecret' \
  http://127.0.0.1:21120/api/sessions/<uuid>/terminate
```

### Session management (hbbr)

Active relay sessions live in `hbbr`, while the public admin API runs in `hbbs`.
When `ADMIN_PORT` and `ADMIN_API_KEY` are set, `hbbr` serves a loopback-only
session API on `ADMIN_PORT + 1` (or `ADMIN_RELAY_PORT`, default bind
`ADMIN_RELAY_BIND=127.0.0.1`) with the same bearer token, and `hbbs` proxies
`/api/sessions` and `/api/sessions/:uuid/terminate` to it. The admin UI shows a
"Sessions (Relay)" table with both endpoints, duration, bytes, and a terminate
button.

For a single-host deployment (systemd or the s6 image), set the same
`ADMIN_PORT` and `ADMIN_API_KEY` for both `hbbs` and `hbbr`; no extra config is
needed. To use a different port or host, set `ADMIN_RELAY_PORT` on both, or set
`RELAY_ADMIN_URL` on `hbbs` (e.g. `RELAY_ADMIN_URL=http://hbbr:21121` with
`ADMIN_RELAY_BIND=0.0.0.0` on `hbbr` when it runs in another container).

Direct (peer-to-peer) RustDesk sessions do not pass through the server, so they
are not listed or terminable here; only relayed sessions are.

### Binding and TLS

By default the API binds to `127.0.0.1` (localhost only), so it is not reachable
from the network. To expose it, set `ADMIN_BIND` to a specific interface or
`0.0.0.0`, and enable TLS by pointing `ADMIN_TLS_CERT` and `ADMIN_TLS_KEY` at a
PEM certificate (with its chain) and PKCS#8 private key:

```bash
ADMIN_PORT=21120 ADMIN_API_KEY=supersecret ADMIN_BIND=0.0.0.0 \
  ADMIN_TLS_CERT=/etc/rustdesk/admin.crt \
  ADMIN_TLS_KEY=/etc/rustdesk/admin.key \
  hbbs
```

With `ADMIN_TLS_CERT`/`ADMIN_TLS_KEY` set the API serves HTTPS; otherwise it
serves plain HTTP and logs a warning. When binding beyond localhost without
built-in TLS, place it behind a reverse proxy that terminates TLS — the token is
a bearer credential sent in the clear over HTTP.

The public admin API (and the console UI) runs on `hbbs`. `hbbr` only serves its
loopback-only session API under `/api/sessions`, which `hbbs` proxies to as described
in [Session management](#session-management-hbbr).

## Database

At runtime the database location comes from **`DB_URL`** (default
`./db_v2.sqlite3`). If unset, `hbbs` creates the SQLite file in its working
directory.

> **Do not confuse `DB_URL` with `DATABASE_URL`.** The `DATABASE_URL` entry in
> the repository's `.env` is used **only at compile time** by `sqlx` to check SQL
> queries; it is **not** read by the running server. Setting `DATABASE_URL` on a
> running server has no effect — use `DB_URL`.

---

## Logging

Both binaries use `flexi_logger`, which honours the standard **`RUST_LOG`**
environment variable (default level `info`). Set it in the process environment
before launching the binary. A value in `.env` or `hbbs`'s `--config` file is
loaded too late and has no effect on logging.

```bash
RUST_LOG=debug hbbs
```

---

## Keys and encryption

The `KEY` / `-k` value can be:

* a **public key** string — clients must present the matching key;
* a **base64‑encoded 64‑byte secret key** — the server derives the public key
  from it;
* **`-` or `_`** — the server loads a key pair from the working directory or
  generates one on first start, writing `id_ed25519` (private) and
  `id_ed25519.pub` (public);
* **empty** — key validation is disabled. `hbbs` still loads or generates key
  files for signing but deliberately leaves its active validation key empty;
  `hbbr` neither loads nor generates a key. Both services then accept clients
  without validating a key. This is the intentional `hbbr` default; use a
  non-empty value when relay key validation is required.

`hbbs` defaults to `-`, so it already loads or generates a key pair without an
explicit `-k _`. `hbbr` intentionally defaults to an empty key to avoid
key-pair setup and mismatch failures. Leave it empty for the default mode
without key validation. To enable relay key validation, give it the same
non-empty key as `hbbs`; both services can reuse key material from a shared
working directory. The `_` value is not a stricter mode than `-` in the current
implementation.

To supply your own key pair, place `id_ed25519` and `id_ed25519.pub` in the
process's **current working directory** before first start. That directory may
differ from the directory containing the executable. For the supervisor Docker
image, the working directory is `/data`.

---

## Docker image variables

The supervisor image (`rustdesk/rustdesk-server-s6`) starts both binaries with
s6 and adds a few convenience variables handled by its service scripts, **not**
by `hbbs`/`hbbr` directly:

| Variable | Default | Description |
|---|---|---|
| `RELAY` | `relay.example.com` | Passed to `hbbs` as `-r $RELAY` (your public address). |
| `ENCRYPTED_ONLY` | `0` | `1` adds `-k _` to both servers. This is redundant for `hbbs`, whose default is `-`, and opts `hbbr` into key validation instead of its intentional empty default. |
| `KEY_PUB` | *(unset)* | If set, written to `/data/id_ed25519.pub` on first start. |
| `KEY_PRIV` | *(unset)* | If set, written to `/data/id_ed25519` on first start. Provide **both** `KEY_PUB` and `KEY_PRIV`, or neither. |

Any variable from the tables above can also be passed straight through the
container's environment (e.g. `-e ALWAYS_USE_RELAY=Y`, `-e RUST_LOG=debug`).

The classic scratch image (`rustdesk/rustdesk-server`) contains only the
binaries and does **not** implement `RELAY`, `ENCRYPTED_ONLY`, `KEY_PUB`, or
`KEY_PRIV`; those variables are ignored by that image.

---

## Examples

### Command line — non-standard ports

```bash
# Tell clients where the relay listens because it is not using port 21117.
hbbs -p 22116 -r rustdesk.example.com:22117
hbbr -p 22117
```

### `.env` file (working directory)

```ini
# Non-standard ports shared by both binaries; hbbr listens on PORT+1.
relay-servers=rustdesk.example.com:22117
PORT=22116
```

### docker-compose

```yaml
services:
  rustdesk-server:
    image: rustdesk/rustdesk-server-s6:latest
    environment:
      - RELAY=rustdesk.example.com:21117
      - ALWAYS_USE_RELAY=Y
      - RUST_LOG=info
      - SINGLE_BANDWIDTH=256
    ports:
      - "21115:21115"
      - "21116:21116"
      - "21116:21116/udp"
      - "21117:21117"
      - "21118:21118"
      - "21119:21119"
    volumes: ["./data:/data"]
    restart: unless-stopped
```

### systemd

```ini
[Service]
Environment=ALWAYS_USE_RELAY=Y
Environment=RUST_LOG=info
ExecStart=/usr/bin/hbbs
```

---

## Port reference

| Port | Proto | Server | Purpose |
|---|---|---|---|
| 21115 | TCP | hbbs | NAT type test (`PORT-1`) |
| 21116 | TCP + UDP | hbbs | ID registration / rendezvous / hole punching (`PORT`) |
| 21117 | TCP | hbbr | Relay (`hbbr PORT`) |
| 21118 | TCP | hbbs | WebSocket rendezvous (`PORT+2`) |
| 21119 | TCP | hbbr | WebSocket relay (`hbbr PORT+2`) |

Ports 21118/21119 are only needed for the web client; you can omit them
otherwise.
