# RustDesk Server (ฉบับปรับปรุง) — คู่มือติดตั้งและผู้ดูแลระบบ

เซิร์ฟเวอร์ RustDesk แบบโฮสต์เอง (Self-hosted) สำหรับให้บริการ **ID/Rendezvous (`hbbs`)**
และ **Relay (`hbbr`)** พร้อมฟีเจอร์สำหรับผู้ดูแลระบบที่เพิ่มเข้ามา:

- **Web Management API** — ดูข้อมูล peer, session ที่เชื่อมต่อผ่าน relay (คู่ IP) และปรับค่าระบบผ่าน HTTP/HTTPS
- **จัดการ session** — ดูว่า IP ใดเชื่อมต่อกับ IP ใด และตัดการเชื่อมต่อ session ที่กำลังทำงานได้
- **Web Admin Console** — หน้าเว็บผู้ดูแลระบบแบบ single-page ที่ `/` (ตาราง peer และ session, ค้นหา, สรุปจำนวน, รีเฟรชอัตโนมัติ, สลับ always-use-relay, ตัด session)
- **ความปลอดภัย** — Bearer Token (`ADMIN_API_KEY`), TLS ในตัว (`ADMIN_TLS_CERT`/`ADMIN_TLS_KEY`) และผูกค่าเริ่มต้นไว้ที่ `127.0.0.1`
- **Self-healing** — Watchdog ตรวจสอบว่า I/O loop ยังทำงาน ถ้าหยุดจะจบโปรเซสเพื่อให้ supervisor (systemd/docker/s6) รีสตาร์ท
- **AAA / Quota** — นับปริมาณข้อมูลที่ relay ต่อ IP และกำหนดโควตา (`RELAY_QUOTA_MB`)
- **ป้องกันสแปม** — จำกัดอัตราการเชื่อมต่อใหม่ต่อ IP (`CONN_RATE_LIMIT`) นอกเหนือจาก blocklist/blacklist เดิม

> เอกสารอ้างอิงตัวแปรทั้งหมด (ภาษาอังกฤษ): [docs/environment-variables.md](docs/environment-variables.md)

---

## สารบัญ

1. [ความต้องการของระบบ](#ความต้องการของระบบ)
2. [การติดตั้ง](#การติดตั้ง)
   - [ติดตั้งจากซอร์สโค้ด](#ติดตั้งจากซอร์สโค้ด)
   - [ติดตั้งแบบ systemd](#ติดตั้งแบบ-systemd)
   - [ติดตั้งด้วย Docker](#ติดตั้งด้วย-docker)
3. [การตั้งค่าพื้นฐาน](#การตั้งค่าพื้นฐาน)
4. [คู่มือผู้ดูแลระบบ (Admin Manual)](#คู่มือผู้ดูแลระบบ-admin-manual)
   - [Web Management API](#web-management-api)
   - [Web Admin Console](#web-admin-console)
   - [ความปลอดภัยของ Admin API (TLS)](#ความปลอดภัยของ-admin-api-tls)
   - [Runtime Console](#runtime-console)
   - [Blocklist / Blacklist](#blocklist--blacklist)
   - [โควตาและสถานะการใช้งาน (AAA)](#โควตาและสถานะการใช้งาน-aaa)
   - [การป้องกันสแปม](#การป้องกันสแปม)
   - [Self-healing Watchdog](#self-healing-watchdog)
   - [คีย์และการเข้ารหัส](#คีย์และการเข้ารหัส)
   - [พอร์ตและการเปิดไฟร์วอลล์](#พอร์ตและการเปิดไฟร์วอลล์)
   - [บันทึกเหตุการณ์ (Logging)](#บันทึกเหตุการณ์-logging)
5. [การแก้ไขปัญหาเบื้องต้น](#การแก้ไขปัญหาเบื้องต้น)

---

## ความต้องการของระบบ

- **ระบบปฏิบัติการ:** Linux (แนะนำ), macOS หรือ Windows (สำหรับ build)
- **Rust toolchain** (stable) หากติดตั้งจากซอร์สโค้ด
- **OpenSSL development headers + pkg-config** สำหรับ build บน Linux
  ```bash
  sudo apt-get install -y build-essential pkg-config libssl-dev
  ```
- **พอร์ตที่ต้องเปิด:** 21115, 21116 (TCP+UDP), 21117 และถ้าใช้เว็บไคลเอนต์เพิ่ม 21118, 21119

---

## การติดตั้ง

### ติดตั้งจากซอร์สโค้ด

```bash
git clone https://github.com/idin9/enhance-rustdesk-server.git
cd enhance-rustdesk-server
git submodule update --init --recursive

cargo build --release
```

จะได้ไฟล์ใน ` target/release/`:

| ไฟล์ | หน้าที่ |
|---|---|
| `hbbs` | ID / Rendezvous server |
| `hbbr` | Relay server |
| `rustdesk-utils` | เครื่องมือ CLI |

คัดลอกไปยังตำแหน่งที่ต้องการ เช่น `/usr/local/bin`:

```bash
sudo install -m 0755 target/release/hbbs target/release/hbbr /usr/local/bin/
```

สร้างโฟลเดอร์ข้อมูลและคีย์ (เช่น `/var/lib/rustdesk-server`):

```bash
sudo mkdir -p /var/lib/rustdesk-server
cd /var/lib/rustdesk-server
```

### ติดตั้งแบบ systemd

สร้างไฟล์ service (มีตัวอย่างในโฟลเดอร์ `systemd/`):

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

เปิดใช้งานและเริ่มบริการ:

```bash
sudo mkdir -p /var/log/rustdesk-server
sudo systemctl daemon-reload
sudo systemctl enable --now rustdesk-hbbs rustdesk-hbbr
sudo systemctl status rustdesk-hbbs rustdesk-hbbr
```

> `Restart=always` ทำให้ systemd รีสตาร์ทเซิร์ฟเวอร์อัตโนมัติ ทำงานร่วมกับ Watchdog ภายในตัวเซิร์ฟเวอร์ (ดูหัวข้อ [Self-healing Watchdog](#self-healing-watchdog))

### ติดตั้งด้วย Docker

มีอิมเมจ 2 แบบ:

- `rustdesk/rustdesk-server-s6` — อิมเมจหลัก ใช้ s6 เป็น supervisor (รองรับตัวแปร `RELAY`, `ENCRYPTED_ONLY`, `KEY_PUB`, `KEY_PRIV`)
- `rustdesk/rustdesk-server` — อิมเมจ scratch ขนาดเล็ก (ไม่รองรับตัวแปรข้างต้น)

ตัวอย่าง `docker-compose.yml`:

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

หรือรันทั้งสองเซิร์ฟเวอร์แยกกัน (แบบ manual):

```bash
docker run -d --name hbbs -p 21115:21115 -p 21116:21116 \
  -p 21116:21116/udp -p 21118:21118 \
  -v $PWD/data:/data rustdesk/rustdesk-server-s6 \
  hbbs -r rustdesk.example.com:21117

docker run -d --name hbbr -p 21117:21117 -p 21119:21119 \
  -v $PWD/data:/data rustdesk/rustdesk-server-s6 hbbr
```

> โฟลเดอร์ข้อมูลคือ `/data` (WorkingDirectory) ในอิมเมจ s6

---

## การตั้งค่าพื้นฐาน

`hbbs` และ `hbbr` อ่านค่าจากแหล่งต่าง ๆ โดยให้ค่าที่มีลำดับความสำคัญสูงกว่าทับค่าที่ต่ำกว่า:

**`hbbs`:** flag → `--config <ไฟล์>` → `.env` → environment ของโปรเซส

**`hbbr`:** flag → `.env` → environment ของโปรเซส

> `RUST_LOG` ต้องกำหนดใน environment ของโปรเซสเท่านั้น (ถูกอ่านก่อนโหลด `.env`)

ตัวอย่าง `.env` (ใน WorkingDirectory):

```ini
relay-servers=rustdesk.example.com:21117
PORT=21116
ALWAYS_USE_RELAY=Y
SINGLE_BANDWIDTH=256
```

ตัวเลือกที่ใช้บ่อย:

| ตัวเลือก | Flag | Env var | ใช้กับ | หน้าที่ |
|---|---|---|---|---|
| คีย์ | `-k` | `KEY` | hbbs, hbbr | `hbbs` โหลด/สร้างให้อัตโนมัติ |
| ที่อยู่ bind | `-b` | `BIND` | hbbs, hbbr | IP ที่จะ listen (ค่าเริ่มต้น: ทุกอินเทอร์เฟซ) |
| พอร์ต | `-p` | `PORT` | hbbs, hbbr | พอร์ต listen (`hbbs`=`21116`, `hbbr`=`21117`) |
| Relay servers | `-r` | `RELAY-SERVERS` | hbbs | ระบุที่อยู่ relay เมื่อไม่ใช่พอร์ตมาตรฐาน |
| บังคับใช้ relay | — | `ALWAYS_USE_RELAY` | hbbs | `Y` = ปิดการเชื่อมต่อตรง |
| ระดับ log | — | `RUST_LOG` | hbbs, hbbr | เช่น `debug` (ค่าเริ่มต้น `info`) |

---

## คู่มือผู้ดูแลระบบ (Admin Manual)

### Web Management API

เปิดใช้งานโดยกำหนด `ADMIN_PORT` และ `ADMIN_API_KEY` ให้ `hbbs`:

```bash
ADMIN_PORT=21120 ADMIN_API_KEY=supersecret hbbs
```

**ค่าเริ่มต้น:** API จะผูกกับ `127.0.0.1` (localhost) เท่านั้น เพื่อไม่ให้เข้าถึงจากเครือข่ายภายนอก

ทุกคำขอต้องแนบ header:

```
Authorization: Bearer <ADMIN_API_KEY>
```

#### Endpoints

| Method | Path | หน้าที่ |
|---|---|---|
| `GET` | `/api/peers` | รายการ peer ทั้งหมดในหน่วยความจำ (id, IP, สถานะออนไลน์, วินาทีตั้งแต่ลงทะเบียนล่าสุด) |
| `GET` | `/api/peers/:id` | ข้อมูล peer รายตัว (คืน `404` หากไม่พบ) |
| `GET` | `/api/sessions` | รายการ relay session ที่กำลังทำงาน พร้อมทั้งสองฝั่ง (`id_a`, `id_b`, `client_a`, `client_b` เป็น `ip:port`), `uuid`, `started_at`, `duration_secs` และ `bytes` (คืน `502` หากต่อ hbbr session API ไม่ได้) |
| `POST` | `/api/sessions/:uuid/terminate` | ตัดการเชื่อมต่อ relay session (`200` พร้อม `{"terminated": true, "uuid": ...}`, `404` หากไม่พบ, `400` หาก uuid ไม่ถูกต้อง) |
| `GET` | `/api/config` | แสดง relay servers และค่า `always-use-relay` |
| `POST` | `/api/config/always-use-relay` | JSON `{"enabled": true\|false}` เพื่อบังคับให้ทุกเซสชันผ่าน relay ทันที |

#### ตัวอย่างการใช้งาน

```bash
# เปิด hbbs พร้อม Admin API ที่พอร์ต 21120
ADMIN_PORT=21120 ADMIN_API_KEY=supersecret hbbs

# ดูรายการ peer
curl -H 'Authorization: Bearer supersecret' http://127.0.0.1:21120/api/peers

# ดู peer รายตัว
curl -H 'Authorization: Bearer supersecret' http://127.0.0.1:21120/api/peers/123456789

# ดูค่าตั้งค่า
curl -H 'Authorization: Bearer supersecret' http://127.0.0.1:21120/api/config

# บังคับให้ทุกเซสชันผ่าน relay
curl -X POST -H 'Authorization: Bearer supersecret' \
  -H 'Content-Type: application/json' \
  -d '{"enabled": true}' \
  http://127.0.0.1:21120/api/config/always-use-relay

# ดู relay session ที่กำลังเชื่อมต่อ (คู่ IP)
curl -H 'Authorization: Bearer supersecret' http://127.0.0.1:21120/api/sessions

# ตัดการเชื่อมต่อ session ตาม uuid
curl -X POST -H 'Authorization: Bearer supersecret' \
  http://127.0.0.1:21120/api/sessions/<uuid>/terminate
```

> Admin API สาธารณะรันอยู่บน `hbbs` ส่วน relay session อยู่ใน `hbbr` ซึ่งมี
> session API ภายในแบบ loopback ให้ `hbbs` proxy ต่อไป (ดูหัวข้อถัดไป)

#### การจัดการ session (hbbr)

เมื่อกำหนด `ADMIN_PORT` และ `ADMIN_API_KEY` ให้ `hbbr` จะเปิด session API ที่พอร์ต
`ADMIN_PORT + 1` (หรือ `ADMIN_RELAY_PORT`) ผูกกับ `ADMIN_RELAY_BIND` (ค่าเริ่มต้น
`127.0.0.1`) และใช้ Bearer token เดียวกัน `hbbs` จะ proxy `/api/sessions` และ
`/api/sessions/:uuid/terminate` ไปที่ `http://127.0.0.1:<ADMIN_PORT + 1>` โดยอัตโนมัติ

สำหรับการติดตั้งบนเครื่องเดียว (systemd หรืออิมเมจ s6) ให้ตั้ง `ADMIN_PORT` และ
`ADMIN_API_KEY` เดียวกันให้ทั้ง `hbbs` และ `hbbr` ก็ใช้งานได้ทันที หากต้องการเปลี่ยนพอร์ต
ให้กำหนด `ADMIN_RELAY_PORT` ให้ทั้งสองตัว หาก `hbbr` อยู่คนละ container หรือคนละเครื่อง
ให้ตั้ง `ADMIN_RELAY_BIND=0.0.0.0` ที่ `hbbr` และ `RELAY_ADMIN_URL` ที่ `hbbs`
(เช่น `RELAY_ADMIN_URL=http://hbbr:21121`)

> session แบบ direct (peer-to-peer) ไม่ได้ผ่านเซิร์ฟเวอร์ จึงไม่แสดงและตัดไม่ได้จากที่นี่
> จะเห็นและตัดได้เฉพาะ session ที่ผ่าน relay เท่านั้น

#### การผูกที่อยู่ (Bind)

- ค่าเริ่มต้น: `127.0.0.1` (ปลอดภัย ไม่เปิดสู่เครือข่าย)
- ต้องการเปิดจากภายนอก ให้กำหนด `ADMIN_BIND` เช่น `0.0.0.0` หรือ IP ของอินเทอร์เฟซที่ต้องการ
- **แนะนำ** ให้เปิด TLS ทุกครั้งเมื่อเปิดสู่เครือข่ายภายนอก (ดูหัวข้อถัดไป) หรือวางหลัง reverse proxy ที่ทำ TLS

### Web Admin Console

`hbbs` มีหน้าเว็บผู้ดูแลระบบแบบ single-page ฝังในตัวที่ `/` และ `/index.html`
(origin เดียวกับ API จึงไม่ต้องตั้ง CORS) เปิด `http://127.0.0.1:21120/`
(หรือ `https://<host>:21120/` เมื่อเปิด TLS) แล้วกรอก `ADMIN_API_KEY` หน้าเว็บจะแสดง:

- ตาราง session (Relay) พร้อมทั้งสองฝั่ง, ระยะเวลา, ปริมาณข้อมูล และปุ่มตัดการเชื่อมต่อ
- ตาราง peer พร้อมป้ายสถานะออนไลน์และเวลาที่เห็นล่าสุด
- ค้นหา peer ตาม ID หรือ IP
- สรุปจำนวน (peers ทั้งหมด, ออนไลน์, sessions, เวลาอัปเดตล่าสุด)
- รีเฟรชอัตโนมัติทุก 10 วินาที
- สวิตช์ `always-use-relay` และรายการ relay servers

คีย์จะถูกเก็บไว้ใน `localStorage` ของเบราว์เซอร์เท่านั้น (ไม่ฝังในหน้าเว็บ)
และจะถูกล้างเมื่อออกจากระบบ โดยเส้นทาง `/api/*` ยังคงต้องใช้ header
`Authorization: Bearer <key>` เหมือนเดิม

### ความปลอดภัยของ Admin API (TLS)

รองรับ HTTPS ในตัวผ่าน `ADMIN_TLS_CERT` (ไฟล์ PEM ของใบรับรอง + chain) และ `ADMIN_TLS_KEY` (private key แบบ PKCS#8)

สร้างใบรับรองสำหรับทดสอบ (self-signed):

```bash
openssl req -x509 -newkey rsa:4096 -keyout admin.key -out admin.crt \
  -days 365 -nodes -subj "/CN=admin.example.com"
```

> หาก private key อยู่ในรูปแบบ traditional (`BEGIN RSA PRIVATE KEY`) ให้แปลงเป็น PKCS#8 ก่อน:
> ```bash
> openssl pkcs8 -topk8 -nocrypt -in admin.key -out admin-pkcs8.key
> ```

รัน `hbbs` พร้อม TLS:

```bash
ADMIN_PORT=21120 ADMIN_API_KEY=supersecret ADMIN_BIND=0.0.0.0 \
  ADMIN_TLS_CERT=/etc/rustdesk/admin.crt \
  ADMIN_TLS_KEY=/etc/rustdesk/admin.key \
  hbbs
```

ทดสอบด้วย curl:

```bash
curl --cacert admin.crt \
  -H 'Authorization: Bearer supersecret' \
  https://admin.example.com:21120/api/peers
```

- หากกำหนดทั้ง `ADMIN_TLS_CERT` และ `ADMIN_TLS_KEY` → API จะให้บริการเป็น HTTPS
- หากไม่กำหนด → ให้บริการเป็น HTTP ธรรมดาและจะมีการเตือนใน log
- การเปิด `ADMIN_BIND` สู่ภายนอกโดยไม่เปิด TLS ควรมี reverse proxy ที่ทำ TLS อยู่หน้า
- **ข้อควรระวัง:** โทเคนเป็น bearer token หากส่งผ่าน HTTP ธรรมดาจะถูกอ่านได้จากเครือข่าย

### Runtime Console

คอนโซลเป็น TCP command transport ที่ฝังอยู่ในเซิร์ฟเวอร์ การเชื่อมต่อจาก loopback จะถูกตีความเป็นคำสั่งเดียว:

```bash
# hbbs: สลับโหมดบังคับ relay ที่พอร์ต PORT-1 (ค่าเริ่มต้น 21115)
printf 'always-use-relay Y' | nc 127.0.0.1 21115

# hbbr: ดูคำสั่งทั้งหมดที่พอร์ต relay (ค่าเริ่มต้น 21117)
printf 'h' | nc 127.0.0.1 21117
```

#### คำสั่งของ hbbs

| คำสั่ง (ย่อ) | หน้าที่ |
|---|---|
| `h` | แสดงรายการคำสั่ง |
| `relay-servers` (`rs`) `<csv>` | ตั้งค่า relay servers ใหม่ |
| `always-use-relay` (`aur`) `[Y\|N]` | เปิด/ปิดการบังคับ relay |
| `ip-blocker` (`ib`) `[<ip>\|<number>] [-]` | ดู/ลบรายการ IP ที่ถูกบล็อกชั่วคราว |
| `ip-changes` (`ic`) `[<id>\|<number>] [-]` | ดู/ลบประวัติการเปลี่ยน IP ของ peer |
| `punch-requests` (`pr`) `[<number>] [-]` | ดู/ล้างบันทึกคำขอ punch-hole |
| `test-geo` (`tg`) `<ip1> <ip2>` | ทดสอบการเลือก relay server |

#### คำสั่งของ hbbr

| คำสั่ง (ย่อ) | หน้าที่ |
|---|---|
| `h` | แสดงรายการคำสั่ง |
| `blacklist-add` (`ba`) `<ip>` / `blacklist-remove` (`br`) `<ip\|all>` | เพิ่ม/ลบ IP ที่จำกัดความเร็ว |
| `blacklist` (`b`) `[<ip>]` | ดูรายการ blacklist |
| `blocklist-add` (`Ba`) `<ip>` / `blocklist-remove` (`Br`) `<ip\|all>` | เพิ่ม/ลบ IP ที่ปฏิเสธการเชื่อมต่อ |
| `blocklist` (`B`) `[<ip>]` | ดูรายการ blocklist |
| `downgrade-threshold` (`dt`) `[value]` | ค่า proportion ของ SINGLE_BANDWIDTH ที่ทำให้ลดความเร็ว |
| `downgrade-start-check` (`t`) `[second]` | เวลาก่อนเริ่มตรวจสอบการลดความเร็ว |
| `limit-speed` (`ls`) `[Mb/s]` | ความเร็วสูงสุดหลังถูกลดความเร็ว |
| `total-bandwidth` (`tb`) `[Mb/s]` | แบนด์วิดท์รวมสูงสุด |
| `single-bandwidth` (`sb`) `[Mb/s]` | แบนด์วิดท์สูงสุดต่อการเชื่อมต่อ |
| `usage` (`u`) | แสดงการใช้งานปัจจุบันของแต่ละการเชื่อมต่อ |
| `quota` (`q`) `[Mb]` | ดู/กำหนดโควตาต่อ IP (0 = ไม่จำกัด) |
| `ip-usage` (`uip`) `[ip]` | ดูปริมาณข้อมูลสะสมต่อ IP |
| `reset-usage` (`ru`) `<ip\|all>` | รีเซ็ตตัวนับการใช้งาน |

### Blocklist / Blacklist

`hbbr` อ่านไฟล์สองไฟล์จาก WorkingDirectory:

- **`blacklist.txt`** — IP ที่จะถูก **จำกัดความเร็ว** (หนึ่ง IP ต่อบรรทัด ข้อความหลังช่องว่างแรกจะถูกละเลย)
- **`blocklist.txt`** — IP ที่จะถูก **ปฏิเสธ** การเชื่อมต่อทันที

แก้ไขแบบสดได้ผ่านคอนโซล `hbbr` (`ba`/`br`, `Ba`/`Br`)

### โควตาและสถานะการใช้งาน (AAA)

`hbbr` นับปริมาณข้อมูลที่ relay สะสมต่อ IP (หน่วยเป็น byte) และสามารถบังคับโควตาได้:

- `RELAY_QUOTA_MB` (ค่าเริ่มต้น `0` = ไม่จำกัด) — เมื่อ IP ใช้งานถึงโควตา คำขอ relay ใหม่จาก IP นั้นจะถูกปฏิเสธ และ relay ที่กำลังทำงานจะถูกปิด
- ตัวนับเก็บในหน่วยความจำ (รีเซ็ตเมื่อรีสตาร์ท `hbbr` หรือสั่ง `reset-usage`)

ตัวอย่าง:

```bash
# ดูโควตาปัจจุบัน
printf 'quota' | nc 127.0.0.1 21117

# ตั้งโควตา 500 MB ต่อ IP แบบสด
printf 'quota 500' | nc 127.0.0.1 21117

# ดูปริมาณข้อมูลสะสมต่อ IP
printf 'ip-usage' | nc 127.0.0.1 21117

# รีเซ็ตของ IP หนึ่ง หรือทั้งหมด
printf 'reset-usage 203.0.113.7' | nc 127.0.0.1 21117
printf 'reset-usage all' | nc 127.0.0.1 21117
```

### การป้องกันสแปม

นอกเหนือจาก `blacklist.txt`/`blocklist.txt` และตัวจำกัดในตัวเดิมแล้ว ยังมีตัวจำกัดอัตราการเชื่อมต่อใหม่ต่อ IP:

| ตัวแปร | ค่าเริ่มต้น | หน้าที่ |
|---|---|---|
| `CONN_RATE_LIMIT` | `120` | จำนวนการเชื่อมต่อ TCP/WS ใหม่สูงสุดต่อ IP ภายในหน้าต่างเวลา (`0` = ปิด) |
| `CONN_RATE_WINDOW_SECS` | `60` | ขนาดหน้าต่างเวลา (วินาที) |

- ใช้กับทั้ง `hbbs` และ `hbbr`
- ใช้กับไคลเอนต์ที่ไม่ใช่ loopback (คอนโซล localhost ไม่ถูกจำกัด)
- การเชื่อมต่อที่เกินขีดจะถูก drop และบันทึก log

### Self-healing Watchdog

`hbbs` มี Watchdog ภายในตัวเฝ้าดูว่า I/O loop หลักยังทำงานหรือไม่ (อัปเดต heartbeat ทุก iteration) หากไม่มีความคืบหน้าเกินเวลาที่กำหนด จะจบโปรเซสเพื่อให้ supervisor รีสตาร์ท:

| ตัวแปร | ค่าเริ่มต้น | หน้าที่ |
|---|---|---|
| `WATCHDOG_TIMEOUT_SECS` | `60` | วินาทีที่ไม่มีความคืบหน้า ก่อนจบโปรเซส (`0` = ปิด) |

> ต้องมี supervisor เช่น `systemd` (`Restart=always`), Docker (`restart: unless-stopped`) หรือ `s6` เพื่อรีสตาร์ทอัตโนมัติ

### คีย์และการเข้ารหัส

ค่า `KEY` / `-k` รองรับ:

- **public key** (สตริง) — ไคลเอนต์ต้องมีคีย์ที่ตรงกัน
- **secret key 64 byte แบบ base64** — เซิร์ฟเวอร์จะคำนวณ public key ให้
- **`-` หรือ `_`** — โหลดคู่คีย์จาก WorkingDirectory หรือสร้างใหม่เมื่อเริ่มครั้งแรก (`id_ed25519` = private, `id_ed25519.pub` = public)
- **ค่าว่าง** — ปิดการตรวจสอบคีย์ (`hbbs` ยังโหลด/สร้างไฟล์คีย์เพื่อใช้ลงนาม แต่ค่าตรวจสอบจะว่าง; `hbbr` ไม่โหลด/สร้างคีย์) ค่าเริ่มต้นของ `hbbr` คือค่าว่าง

- `hbbs` ใช้ค่าเริ่มต้น `-` จึงโหลด/สร้างคู่คีย์อัตโนมัติ
- หากต้องการให้ `hbbr` ตรวจสอบคีย์ ให้ใส่คีย์เดียวกับ `hbbs`
- หากต้องการใช้คู่คีย์ที่เตรียมไว้เอง วาง `id_ed25519` และ `id_ed25519.pub` ใน WorkingDirectory ก่อนเริ่มครั้งแรก

### พอร์ตและการเปิดไฟร์วอลล์

| พอร์ต | โปรโตคอล | เซิร์ฟเวอร์ | หน้าที่ |
|---|---|---|---|
| 21115 | TCP | hbbs | NAT type test (`PORT-1`) |
| 21116 | TCP + UDP | hbbs | ID registration / rendezvous / hole punching (`PORT`) |
| 21117 | TCP | hbbr | Relay (`hbbr PORT`) |
| 21118 | TCP | hbbs | WebSocket rendezvous (`PORT+2`) |
| 21119 | TCP | hbbr | WebSocket relay (`hbbr PORT+2`) |

พอร์ต 21118/21119 จำเป็นเฉพาะเมื่อใช้เว็บไคลเอนต์

ตัวอย่าง ufw:

```bash
sudo ufw allow 21115/tcp
sudo ufw allow 21116/tcp
sudo ufw allow 21116/udp
sudo ufw allow 21117/tcp
sudo ufw allow 21118/tcp
sudo ufw allow 21119/tcp
```

### บันทึกเหตุการณ์ (Logging)

ทั้งสองไบนารีใช้ `flexi_logger` ซึ่งอ่าน `RUST_LOG` (ค่าเริ่มต้น `info`) ต้องกำหนดใน environment ของโปรเซสก่อนเริ่ม:

```bash
RUST_LOG=debug hbbs
```

---

## การแก้ไขปัญหาเบื้องต้น

| อาการ | แนวทางตรวจสอบ |
|---|---|
| Admin API เรียกไม่ได้ | ตรวจว่า `ADMIN_PORT` และ `ADMIN_API_KEY` ถูกตั้งค่า และ API ผูกที่ `ADMIN_BIND` (ค่าเริ่มต้น `127.0.0.1`) |
| เรียก API ได้ `401` | ตรวจ header `Authorization: Bearer <ADMIN_API_KEY>` ให้ตรง และไม่มีช่องว่างเกิน |
| ไม่สามารถเชื่อมต่อจากภายนอกได้ | ตรวจ `ADMIN_BIND` ต้องเป็น `0.0.0.0` หรือ IP ที่ต้องการ และเปิดไฟร์วอลล์/พอร์ต |
| TLS ไม่ทำงาน | ตรวจว่าไฟล์ cert/key อ่านได้, key เป็น PKCS#8 และกำหนดทั้ง `ADMIN_TLS_CERT` และ `ADMIN_TLS_KEY` |
| เซิร์ฟเวอร์รีสตาร์ทเป็นระยะ | ดู log ว่ามาจาก Watchdog (`WATCHDOG_TIMEOUT_SECS`) หรือไม่; หากใช้ সময়นานผิดปกติให้เพิ่มค่า |
| Client ถูกปฏิเสธบ่อย | ตรวจ `CONN_RATE_LIMIT`/`CONN_RATE_WINDOW_SECS` และ `blocklist.txt` |
| Relay หยุดทำงานเมื่อใช้ครบโควตา | ตรวจ `RELAY_QUOTA_MB` และ `ip-usage`; รีเซ็ตด้วย `reset-usage` |
| ค้นหา/แก้ไขค่าที่รันอยู่ | ใช้ Runtime Console (`always-use-relay`, `rs`, `quota`, `ba`/`br`, `Ba`/`Br`) |

> เอกสารอ้างอิงแบบเต็มสำหรับตัวแปรทั้งหมด: [docs/environment-variables.md](docs/environment-variables.md)
