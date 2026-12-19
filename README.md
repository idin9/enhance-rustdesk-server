# RustDesk Server (Enhanced) — Installation & Admin Manual

Self-hosted **RustDesk ID/Rendezvous (`hbbs`)** and **Relay (`hbbr`)** servers with
administrator features added on top of the upstream open-source server:

- **Web Management API** — inspect peers, active relay sessions (paired IPs), and change runtime settings over HTTP/HTTPS
- **Session control** — list which client IPs are connected and terminate an active relay session
- **Web Admin Console** — built-in single-page UI at `/` (peer and session tables, search, totals, auto-refresh, relay toggle, terminate sessions)
- **Security** — Bearer token (`ADMIN_API_KEY`), built-in TLS (`ADMIN_TLS_CERT`/`ADMIN_TLS_KEY`), localhost-by-default bind
- **Self-healing** — IO-loop watchdog that exits on stalls so a supervisor (systemd/Docker/s6) restarts the server
- **AAA / Quota** — per-IP relayed-data accounting (`ip-usage`) and enforcement (`RELAY_QUOTA_MB`)
- **Spam protection** — per-IP connection rate limiting (`CONN_RATE_LIMIT`) in addition to the existing blocklist/blacklist

**ภาษาไทย:** [คู่มือติดตั้งและคู่มือผู้ดูแลระบบ (Thai manual)](README.th.md)

Full reference for every option (English): [docs/environment-variables.md](docs/environment-variables.md)

---

## Table of Contents

1. [Requirements](#requirements)
2. [Installation](#installation)
   - [Build from source](#build-from-source)
   - [systemd installation](#systemd-installation)
   - [Docker installation](#docker-installation)
3. [Basic Configuration](#basic-configuration)
4. [Admin Manual](#admin-manual)
   - [Web Management API](#web-management-api)
   - [Web Admin Console](#web-admin-console)
   - [Admin API Security (TLS)](#admin-api-security-tls)
   - [Runtime Console](#runtime-console)
   - [Blocklist / Blacklist](#blocklist--blacklist)
   - [Quota and Usage Accounting (AAA)](#quota-and-usage-accounting-aaa)
   - [Spam Protection](#spam-protection)
   - [Self-healing Watchdog](#self-healing-watchdog)
   - [Keys and Encryption](#keys-and-encryption)
   - [Ports and Firewall](#ports-and-firewall)
   - [Logging](#logging)
5. [Troubleshooting](#troubleshooting)

---

## Requirements

- **OS:** Linux (recommended), macOS, or Windows
- **Rust toolchain** (stable) if building from source
- **OpenSSL development headers + pkg-config** when building on Linux
  ```bash
  sudo apt-get install -y build-essential pkg-config libssl-dev
  ```
- **Ports:** 21115, 21116 (TCP+UDP), 21117; add 21118 and 21119 if you use the web client

---

## Installation

### Build from source

```bash
git clone https://github.com/idin9/enhance-rustdesk-server.git
cd enhance-rustdesk-server
git submodule update --init --recursive

cargo build --release
```

Binaries are produced in `target/release/`:

| Binary | Purpose |
|---|---|
| `hbbs` | ID / Rendezvous server |
| `hbbr` | Relay server |
| `rustdesk-utils` | CLI utilities |

Install them and create a working/data directory:

```bash
sudo install -m 0755 target/release/hbbs target/release/hbbr /usr/local/bin/
sudo mkdir -p /var/lib/rustdesk-server
```

### systemd installation

Create the service units (samples are also in the `systemd/` directory):

`/etc/systemd/system/rustdesk-hbbs.service`

```ini
[Unit]
Description=RustDesk Signal Server

[Service]
Type=simple
LimitNOFILE=1000000
ExecStart=/usr/local/bin/hbbs
WorkingDirectory=/var/lib/rustdesk-server/
User=
Group=
Restart=always
StandardOutput=append:/var/log/rustdesk-server/hbbs.log
StandardError=append:/var/log/rustdesk-server/hbbs.error
RestartSec=10

[Install]
WantedBy=multi-user.target
```

`/etc/systemd/system/rustdesk-hbbr.service`

```ini
[Unit]
Description=RustDesk Relay Server

[Service]
Type=simple
LimitNOFILE=1000000
ExecStart=/usr/local/bin/hbbr
WorkingDirectory=/var/lib/rustdesk-server/
User=
Group=
Restart=always
StandardOutput=append:/var/log/rustdesk-server/hbbr.log
StandardError=append:/var/log/rustdesk-server/hbbr.error
RestartSec=10

[Install]
WantedBy=multi-user.target
```

Enable and start:

```bash
sudo mkdir -p /var/log/rustdesk-server
sudo systemctl daemon-reload
sudo systemctl enable --now rustdesk-hbbs rustdesk-hbbr
sudo systemctl status rustdesk-hbbs rustdesk-hbbr
```

> `Restart=always` makes systemd restart the servers automatically; together with the in-process watchdog this gives self-healing (see [Self-healing Watchdog](#self-healing-watchdog)).

### Docker installation

Two images exist:

- `rustdesk/rustdesk-server-s6` — supervisor image using s6 (supports `RELAY`, `ENCRYPTED_ONLY`, `KEY_PUB`, `KEY_PRIV`)
- `rustdesk/rustdesk-server` — small scratch image (does not support those variables)

Example `docker-compose.yml`:

```yaml
services:
  hbbs:
    container_name: hbbs
    image: rustdesk/rustdesk-server-s6:latest
    ports:
      - "21115:21115"
      - "21116:21116"
      - "21116:21116/udp"
      - "21117:21117"
      - "21118:21118"
      - "21119:21119"
    environment:
      - RELAY=rustdesk.example.com:21117
      - ALWAYS_USE_RELAY=Y
      - RUST_LOG=info
    volumes:
      - ./data:/data
    restart: unless-stopped
```

Or run the two servers separately:

```bash
docker run -d --name hbbs -p 21115:21115 -p 21116:21116 \
  -p 21116:21116/udp -p 21118:21118 \
  -v $PWD/data:/data rustdesk/rustdesk-server-s6 \
  hbbs -r rustdesk.example.com:21117

docker run -d --name hbbr -p 21117:21117 -p 21119:21119 \
  -v $PWD/data:/data rustdesk/rustdesk-server-s6 hbbr
```

> The s6 image's data/working directory is `/data`.

---

## Basic Configuration

`hbbs` and `hbbr` read configuration from several sources; a higher-precedence source
overrides the same value from a lower one:

**`hbbs`:** flag → `--config <file>` → `.env` → process environment

**`hbbr`:** flag → `.env` → process environment

> `RUST_LOG` is only read from the process environment (it is initialised before `.env` is loaded).

Example `.env` in the working directory:

```ini
relay-servers=rustdesk.example.com:21117
PORT=21116
ALWAYS_USE_RELAY=Y
SINGLE_BANDWIDTH=256
```

Most common options:

| Option | Flag | Env var | Applies to | Purpose |
|---|---|---|---|---|
| Key | `-k` | `KEY` | hbbs, hbbr | `hbbs` loads/generates one by default |
| Bind address | `-b` | `BIND` | hbbs, hbbr | Local IP to listen on (default: all interfaces) |
| Port | `-p` | `PORT` | hbbs, hbbr | Listening port (`hbbs`=`21116`, `hbbr`=`21117`) |
| Relay servers | `-r` | `RELAY-SERVERS` | hbbs | Override when the relay is on a different address/non-standard port |
| Force relay | — | `ALWAYS_USE_RELAY` | hbbs | `Y` disables direct connections |
| Log level | — | `RUST_LOG` | hbbs, hbbr | e.g. `debug` (default `info`) |

---

## Admin Manual

### Web Management API

Enable it by setting `ADMIN_PORT` and `ADMIN_API_KEY` for `hbbs`:

```bash
ADMIN_PORT=21120 ADMIN_API_KEY=supersecret hbbs
```

**By default the API binds to `127.0.0.1` (localhost only)** so it is not reachable from
the network.

Every request must send the header:

```
Authorization: Bearer <ADMIN_API_KEY>
```

#### Endpoints

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/api/peers` | List all peers currently in memory (id, IP, online state, seconds since last registration) |
| `GET` | `/api/peers/:id` | Show one peer by id (`404` when unknown) |
| `GET` | `/api/sessions` | List active relay sessions with both legs (`id_a`, `id_b`, `client_a`, `client_b` as `ip:port`), `uuid`, `started_at`, `duration_secs`, and relayed `bytes`; `502` if hbbr's session API is unreachable |
| `POST` | `/api/sessions/:uuid/terminate` | Terminate an active relay session (`200` with `{"terminated": true, "uuid": ...}`, `404` when unknown, `400` for invalid uuid) |
| `GET` | `/api/config` | Show relay servers and the `always-use-relay` flag |
| `POST` | `/api/config/always-use-relay` | JSON `{"enabled": true\|false}` to force all sessions through the relay at runtime |

#### Examples

```bash
# Start hbbs with the management API on port 21120
ADMIN_PORT=21120 ADMIN_API_KEY=supersecret hbbs

# List peers
curl -H 'Authorization: Bearer supersecret' http://127.0.0.1:21120/api/peers

# Show one peer
curl -H 'Authorization: Bearer supersecret' http://127.0.0.1:21120/api/peers/123456789

# Show config
curl -H 'Authorization: Bearer supersecret' http://127.0.0.1:21120/api/config

# Force every session through the relay
curl -X POST -H 'Authorization: Bearer supersecret' \
  -H 'Content-Type: application/json' \
  -d '{"enabled": true}' \
  http://127.0.0.1:21120/api/config/always-use-relay

# List active relay sessions (which IPs are paired)
curl -H 'Authorization: Bearer supersecret' http://127.0.0.1:21120/api/sessions

# Terminate a session by uuid
curl -X POST -H 'Authorization: Bearer supersecret' \
  http://127.0.0.1:21120/api/sessions/<uuid>/terminate
```

> The public admin API runs on `hbbs`. Active relay sessions live in `hbbr`, which
> serves an internal loopback session API that `hbbs` proxies to (see below).

#### Session management (hbbr)

When `ADMIN_PORT` and `ADMIN_API_KEY` are set, `hbbr` serves its session API on
`ADMIN_PORT + 1` (or `ADMIN_RELAY_PORT`) bound to `ADMIN_RELAY_BIND` (default
`127.0.0.1`), using the same Bearer token. `hbbs` proxies `/api/sessions` and
`/api/sessions/:uuid/terminate` to it, defaulting to
`http://127.0.0.1:<ADMIN_PORT + 1>`.

For a single-host deployment (systemd or the s6 image), set the same
`ADMIN_PORT` and `ADMIN_API_KEY` for both `hbbs` and `hbbr`. To override the
port, set `ADMIN_RELAY_PORT` on both. If `hbbr` runs in another container or
host, set `ADMIN_RELAY_BIND=0.0.0.0` on `hbbr` and `RELAY_ADMIN_URL` on `hbbs`
(e.g. `http://hbbr:21121`).

Direct (peer-to-peer) RustDesk sessions do not pass through the server, so they
are not listed or terminable here. Only relayed sessions appear.

#### Binding

- Default: `127.0.0.1` (safe, not exposed to the network)
- To expose it, set `ADMIN_BIND` (e.g. `0.0.0.0` or a specific interface IP)
- Always enable TLS when exposing it, or put it behind a TLS-terminating reverse proxy

### Web Admin Console

`hbbs` also serves an embedded single-page admin console at `/` and `/index.html`
(same origin as the API, so no CORS is needed). Open
`http://127.0.0.1:21120/` (or `https://<host>:21120/` when TLS is enabled),
enter `ADMIN_API_KEY`, and the console shows:

- Peer table with online badge and last-seen age
- Sessions (Relay) table with both endpoints, duration, bytes, and a terminate button
- Search by peer ID or IP
- Totals (all peers, online, active sessions, last update)
- Auto-refresh every 10 seconds
- `always-use-relay` toggle and the relay-server list

The key is kept only in the browser's `localStorage` (never embedded in the page)
and is cleared when you log out. The `/api/*` routes still require the same
`Authorization: Bearer <key>` header.

### Admin API Security (TLS)

Built-in HTTPS is enabled with `ADMIN_TLS_CERT` (PEM certificate + chain) and
`ADMIN_TLS_KEY` (PKCS#8 private key).

Create a self-signed certificate for testing:

```bash
openssl req -x509 -newkey rsa:4096 -keyout admin.key -out admin.crt \
  -days 365 -nodes -subj "/CN=admin.example.com"
```

> If your private key is in the traditional format (`BEGIN RSA PRIVATE KEY`),
> convert it to PKCS#8 first:
> ```bash
> openssl pkcs8 -topk8 -nocrypt -in admin.key -out admin-pkcs8.key
> ```

Run `hbbs` with TLS:

```bash
ADMIN_PORT=21120 ADMIN_API_KEY=supersecret ADMIN_BIND=0.0.0.0 \
  ADMIN_TLS_CERT=/etc/rustdesk/admin.crt \
  ADMIN_TLS_KEY=/etc/rustdesk/admin.key \
  hbbs
```

Test with curl:

```bash
curl --cacert admin.crt \
  -H 'Authorization: Bearer supersecret' \
  https://admin.example.com:21120/api/peers
```

- Both `ADMIN_TLS_CERT` and `ADMIN_TLS_KEY` set → API serves HTTPS
- Neither set → API serves plain HTTP and logs a warning
- Binding beyond localhost without TLS should sit behind a TLS reverse proxy
- **Caution:** the token is a bearer credential; over plain HTTP it can be read on the network

### Runtime Console

The consoles are TCP command transports built into the servers. A loopback connection
is treated as a single console command:

```bash
# hbbs: toggle forced relay on PORT-1 (21115 by default)
printf 'always-use-relay Y' | nc 127.0.0.1 21115

# hbbr: list commands on its relay port (21117 by default)
printf 'h' | nc 127.0.0.1 21117
```

#### `hbbs` commands

| Command (short) | Purpose |
|---|---|
| `h` | Show command list |
| `relay-servers` (`rs`) `<csv>` | Set relay servers |
| `always-use-relay` (`aur`) `[Y\|N]` | Toggle forced relay |
| `ip-blocker` (`ib`) `[<ip>\|<number>] [-]` | Inspect/remove temporarily blocked IPs |
| `ip-changes` (`ic`) `[<id>\|<number>] [-]` | Inspect/remove peer IP-change history |
| `punch-requests` (`pr`) `[<number>] [-]` | Show/clear punch-hole request records |
| `test-geo` (`tg`) `<ip1> <ip2>` | Test relay-server selection |

#### `hbbr` commands

| Command (short) | Purpose |
|---|---|
| `h` | Show command list |
| `blacklist-add` (`ba`) `<ip>` / `blacklist-remove` (`br`) `<ip\|all>` | Add/remove bandwidth-limited IPs |
| `blacklist` (`b`) `[<ip>]` | Show blacklist |
| `blocklist-add` (`Ba`) `<ip>` / `blocklist-remove` (`Br`) `<ip\|all>` | Add/remove refused IPs |
| `blocklist` (`B`) `[<ip>]` | Show blocklist |
| `downgrade-threshold` (`dt`) `[value]` | Proportion of `SINGLE_BANDWIDTH` that triggers downgrade |
| `downgrade-start-check` (`t`) `[second]` | Delay before the downgrade check starts |
| `limit-speed` (`ls`) `[Mb/s]` | Speed cap after downgrade |
| `total-bandwidth` (`tb`) `[Mb/s]` | Aggregate bandwidth cap |
| `single-bandwidth` (`sb`) `[Mb/s]` | Per-connection bandwidth cap |
| `usage` (`u`) | Show current per-connection usage |
| `quota` (`q`) `[Mb]` | Show/set per-IP quota (0 = unlimited) |
| `ip-usage` (`uip`) `[ip]` | Show cumulative relayed data per IP |
| `reset-usage` (`ru`) `<ip\|all>` | Reset usage counters |

### Blocklist / Blacklist

`hbbr` reads two optional files from its working directory:

- **`blacklist.txt`** — IPs that are **bandwidth-limited** (one IP per line; text after the first space is ignored)
- **`blocklist.txt`** — IPs that are **refused** outright

Both can also be edited live through the `hbbr` console (`ba`/`br`, `Ba`/`Br`).

### Quota and Usage Accounting (AAA)

`hbbr` tracks cumulative relayed bytes per IP and can enforce a quota:

- `RELAY_QUOTA_MB` (default `0` = unlimited) — once an IP reaches the quota, new relay requests from that IP are refused and active relays are closed
- Counters live in memory (reset on `hbbr` restart or via `reset-usage`)

```bash
# Show current quota
printf 'quota' | nc 127.0.0.1 21117

# Set quota to 500 MB per IP at runtime
printf 'quota 500' | nc 127.0.0.1 21117

# Show cumulative data per IP
printf 'ip-usage' | nc 127.0.0.1 21117

# Reset one IP or all counters
printf 'reset-usage 203.0.113.7' | nc 127.0.0.1 21117
printf 'reset-usage all' | nc 127.0.0.1 21117
```

### Spam Protection

Beyond the existing blocklist/blacklist and built-in limits, new connections are
rate-limited per IP:

| Variable | Default | Purpose |
|---|---|---|
| `CONN_RATE_LIMIT` | `120` | Max new TCP/WS connections per IP per window (`0` disables) |
| `CONN_RATE_WINDOW_SECS` | `60` | Sliding window length in seconds |

- Applies to both `hbbs` and `hbbr`
- Applies to non-loopback clients (the localhost console is never limited)
- Excess connections are dropped and logged

### Self-healing Watchdog

`hbbs` runs an in-process watchdog that checks whether the main IO loop is making
progress (heartbeat updated every iteration). If it stalls past the timeout, the
process exits so the supervisor can restart it:

| Variable | Default | Purpose |
|---|---|---|
| `WATCHDOG_TIMEOUT_SECS` | `60` | Seconds without progress before exiting (`0` disables) |

> A supervisor is still required to restart the process: `systemd` (`Restart=always`),
> Docker (`restart: unless-stopped`), or `s6`.

### Keys and Encryption

The `KEY` / `-k` value can be:

- a **public key** string — clients must present the matching key
- a **base64 64-byte secret key** — the server derives the public key
- **`-` or `_`** — load a key pair from the working directory or generate one on first start (`id_ed25519` private, `id_ed25519.pub` public)
- **empty** — key validation disabled (`hbbs` still loads/generates key files for signing but leaves validation empty; `hbbr` neither loads nor generates a key). This is the intentional `hbbr` default

- `hbbs` defaults to `-`, so it loads/generates a key pair automatically
- To enable relay key validation, give `hbbr` the same non-empty key as `hbbs`
- To supply your own key pair, place `id_ed25519` and `id_ed25519.pub` in the working directory before first start

### Ports and Firewall

| Port | Protocol | Server | Purpose |
|---|---|---|---|
| 21115 | TCP | hbbs | NAT type test (`PORT-1`) |
| 21116 | TCP + UDP | hbbs | ID registration / rendezvous / hole punching (`PORT`) |
| 21117 | TCP | hbbr | Relay (`hbbr PORT`) |
| 21118 | TCP | hbbs | WebSocket rendezvous (`PORT+2`) |
| 21119 | TCP | hbbr | WebSocket relay (`hbbr PORT+2`) |

Ports 21118/21119 are only needed for the web client.

Example ufw rules:

```bash
sudo ufw allow 21115/tcp
sudo ufw allow 21116/tcp
sudo ufw allow 21116/udp
sudo ufw allow 21117/tcp
sudo ufw allow 21118/tcp
sudo ufw allow 21119/tcp
```

### Logging

Both binaries use `flexi_logger`, which honours `RUST_LOG` (default `info`). It must be
set in the process environment before launch:

```bash
RUST_LOG=debug hbbs
```

---

## Troubleshooting

| Symptom | What to check |
|---|---|
| Admin API unreachable | Confirm `ADMIN_PORT` and `ADMIN_API_KEY` are set, and that the API is bound to `ADMIN_BIND` (default `127.0.0.1`) |
| API returns `401` | Check the `Authorization: Bearer <ADMIN_API_KEY>` header matches exactly, with no extra spaces |
| Cannot connect from outside | `ADMIN_BIND` must be `0.0.0.0` or the desired interface IP; open firewall/port |
| TLS not working | Check cert/key are readable, the key is PKCS#8, and both `ADMIN_TLS_CERT` and `ADMIN_TLS_KEY` are set |
| Server restarts periodically | Check logs for the watchdog (`WATCHDOG_TIMEOUT_SECS`); raise it if legitimate work is slow |
| Clients rejected frequently | Check `CONN_RATE_LIMIT`/`CONN_RATE_WINDOW_SECS` and `blocklist.txt` |
| Relay stops when quota is reached | Check `RELAY_QUOTA_MB` and `ip-usage`; reset with `reset-usage` |
| Change settings at runtime | Use the Runtime Console (`always-use-relay`, `rs`, `quota`, `ba`/`br`, `Ba`/`Br`) |

> Full reference for every variable: [docs/environment-variables.md](docs/environment-variables.md)
