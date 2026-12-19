use async_speed_limit::Limiter;
use async_trait::async_trait;
use hbb_common::{
    allow_err, bail,
    bytes::{Bytes, BytesMut},
    futures_util::{sink::SinkExt, stream::StreamExt},
    log,
    protobuf::Message as _,
    rendezvous_proto::*,
    sleep,
    tcp::FramedStream,
    timeout,
    tokio::{
        self,
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::{watch, Mutex, RwLock},
        time::{interval, Duration},
    },
    ResultType,
};
use sodiumoxide::crypto::sign;
use std::{
    collections::{HashMap, HashSet},
    io::prelude::*,
    io::Error,
    net::{IpAddr, SocketAddr},
    sync::atomic::{AtomicU64, AtomicUsize, Ordering},
    sync::Arc,
};

type Usage = (usize, usize, usize, usize);
// Waiting leg holds the peer's generation guard, stream, and the RequestRelay identity.
type WaitingPeer = (Arc<()>, Box<dyn StreamTrait>, SocketAddr, String);

/// An active paired relay connection. `client_a` is the first leg that waited in
/// `PEERS`, `client_b` is the second leg that completed the pair.
struct RelaySessionHandle {
    uuid: String,
    id_a: String,
    id_b: String,
    client_a: SocketAddr,
    client_b: SocketAddr,
    started_at: u64,
    bytes: Arc<AtomicU64>,
    cancel: watch::Sender<bool>,
}

/// Serialized view of an active relay session for the admin API.
#[derive(serde::Serialize)]
pub(crate) struct RelaySessionView {
    pub uuid: String,
    pub id_a: String,
    pub id_b: String,
    pub client_a: String,
    pub client_b: String,
    pub started_at: u64,
    pub duration_secs: u64,
    pub bytes: u64,
}

lazy_static::lazy_static! {
    static ref PEERS: Mutex<HashMap<String, WaitingPeer>> = Default::default();
    static ref SESSIONS: RwLock<HashMap<String, Arc<RelaySessionHandle>>> = Default::default();
    static ref USAGE: RwLock<HashMap<String, Usage>> = Default::default();
    static ref BLACKLIST: RwLock<HashSet<String>> = Default::default();
    static ref BLOCKLIST: RwLock<HashSet<String>> = Default::default();
    // Cumulative relayed bytes per client IP, for AAA quota enforcement and reporting.
    static ref IP_USAGE: RwLock<HashMap<String, u64>> = Default::default();
    static ref CONN_RATE_LIMITER: crate::common::IpRateLimiter = {
        let limit = crate::common::get_arg_or("CONN_RATE_LIMIT", "120".to_owned())
            .parse().unwrap_or(120);
        let window = crate::common::get_arg_or("CONN_RATE_WINDOW_SECS", "60".to_owned())
            .parse().unwrap_or(60);
        crate::common::IpRateLimiter::new(limit, window)
    };
}

static DOWNGRADE_THRESHOLD_100: AtomicUsize = AtomicUsize::new(66); // 0.66
static DOWNGRADE_START_CHECK: AtomicUsize = AtomicUsize::new(1_800_000); // in ms
static LIMIT_SPEED: AtomicUsize = AtomicUsize::new(32 * 1024 * 1024); // in bit/s
static TOTAL_BANDWIDTH: AtomicUsize = AtomicUsize::new(1024 * 1024 * 1024); // in bit/s
static SINGLE_BANDWIDTH: AtomicUsize = AtomicUsize::new(128 * 1024 * 1024); // in bit/s
// Per-IP cumulative relay quota in bytes; 0 disables enforcement.
static QUOTA_BYTES: AtomicUsize = AtomicUsize::new(0);
// Only the relay request that opens a pair is a framed message of ours; pairing lifts this
// for a leg that stays framed.
const MAX_RELAY_REQUEST_LEN: usize = 128 << 10;
// Fixed at the handshake, so it is sized for the session a websocket leg carries once paired.
const WS_BUFFER_SIZE: usize = 64 << 10;
// tungstenite's defaults, so lifting the bound restores the transport rather than widening it.
const WS_DEFAULT_MAX_MESSAGE_SIZE: usize = 64 << 20;
const WS_DEFAULT_MAX_FRAME_SIZE: usize = 16 << 20;
const BLACKLIST_FILE: &str = "blacklist.txt";
const BLOCKLIST_FILE: &str = "blocklist.txt";

#[tokio::main(flavor = "multi_thread")]
pub async fn start_with_bind(
    bind_addr: Option<IpAddr>,
    port: &str,
    key: &str,
) -> ResultType<()> {
    let key = get_server_sk(key)?;
    if let Ok(mut file) = std::fs::File::open(BLACKLIST_FILE) {
        let mut contents = String::new();
        if file.read_to_string(&mut contents).is_ok() {
            for x in contents.split('\n') {
                if let Some(ip) = x.trim().split(' ').next() {
                    BLACKLIST.write().await.insert(ip.to_owned());
                }
            }
        }
    }
    log::info!(
        "#blacklist({}): {}",
        BLACKLIST_FILE,
        BLACKLIST.read().await.len()
    );
    if let Ok(mut file) = std::fs::File::open(BLOCKLIST_FILE) {
        let mut contents = String::new();
        if file.read_to_string(&mut contents).is_ok() {
            for x in contents.split('\n') {
                if let Some(ip) = x.trim().split(' ').next() {
                    BLOCKLIST.write().await.insert(ip.to_owned());
                }
            }
        }
    }
    log::info!(
        "#blocklist({}): {}",
        BLOCKLIST_FILE,
        BLOCKLIST.read().await.len()
    );
    let admin_port = crate::common::get_arg_opt("ADMIN_PORT")
        .and_then(|v| v.parse::<u16>().ok());
    let relay_admin_port = crate::common::get_arg_opt("ADMIN_RELAY_PORT")
        .and_then(|v| v.parse::<u16>().ok())
        .or_else(|| admin_port.map(|p| p.saturating_add(1)));
    let admin_key = crate::common::get_arg("ADMIN_API_KEY");
    if let Some(relay_admin_port) = relay_admin_port {
        if admin_key.is_empty() {
            log::warn!("ADMIN_RELAY_PORT set but ADMIN_API_KEY is empty; relay admin API disabled");
        } else {
            tokio::spawn(async move {
                if let Err(err) =
                    crate::relay_admin::start(relay_admin_port, admin_key).await
                {
                    log::error!("relay admin server: {err}");
                }
            });
        }
    }
    let port: u16 = port.parse()?;
    log::info!("Listening on tcp :{}", port);
    let port2 = port + 2;
    log::info!("Listening on websocket :{}", port2);
    let main_task = async move {
        loop {
            log::info!("Start");
            io_loop(
                crate::common::listen_tcp(bind_addr, port).await?,
                crate::common::listen_tcp(bind_addr, port2).await?,
                crate::common::listen_console(bind_addr, port).await?,
                &key,
            )
            .await;
        }
    };
    let listen_signal = crate::common::listen_signal();
    tokio::select!(
        res = main_task => res,
        res = listen_signal => res,
    )
}

fn check_params() {
    let tmp = crate::common::get_arg("DOWNGRADE_THRESHOLD")
        .parse::<f64>()
        .unwrap_or(0.);
    if tmp > 0. {
        DOWNGRADE_THRESHOLD_100.store((tmp * 100.) as _, Ordering::SeqCst);
    }
    log::info!(
        "DOWNGRADE_THRESHOLD: {}",
        DOWNGRADE_THRESHOLD_100.load(Ordering::SeqCst) as f64 / 100.
    );
    let tmp = crate::common::get_arg("DOWNGRADE_START_CHECK")
        .parse::<usize>()
        .unwrap_or(0);
    if tmp > 0 {
        DOWNGRADE_START_CHECK.store(tmp * 1000, Ordering::SeqCst);
    }
    log::info!(
        "DOWNGRADE_START_CHECK: {}s",
        DOWNGRADE_START_CHECK.load(Ordering::SeqCst) / 1000
    );
    let tmp = crate::common::get_arg("LIMIT_SPEED")
        .parse::<f64>()
        .unwrap_or(0.);
    if tmp > 0. {
        LIMIT_SPEED.store((tmp * 1024. * 1024.) as usize, Ordering::SeqCst);
    }
    log::info!(
        "LIMIT_SPEED: {}Mb/s",
        LIMIT_SPEED.load(Ordering::SeqCst) as f64 / 1024. / 1024.
    );
    let tmp = crate::common::get_arg("TOTAL_BANDWIDTH")
        .parse::<f64>()
        .unwrap_or(0.);
    if tmp > 0. {
        TOTAL_BANDWIDTH.store((tmp * 1024. * 1024.) as usize, Ordering::SeqCst);
    }

    log::info!(
        "TOTAL_BANDWIDTH: {}Mb/s",
        TOTAL_BANDWIDTH.load(Ordering::SeqCst) as f64 / 1024. / 1024.
    );
    let tmp = crate::common::get_arg("SINGLE_BANDWIDTH")
        .parse::<f64>()
        .unwrap_or(0.);
    if tmp > 0. {
        SINGLE_BANDWIDTH.store((tmp * 1024. * 1024.) as usize, Ordering::SeqCst);
    }
    log::info!(
        "SINGLE_BANDWIDTH: {}Mb/s",
        SINGLE_BANDWIDTH.load(Ordering::SeqCst) as f64 / 1024. / 1024.
    );
    let tmp = crate::common::get_arg("RELAY_QUOTA_MB")
        .parse::<f64>()
        .unwrap_or(0.);
    if tmp > 0. {
        QUOTA_BYTES.store((tmp * 1024. * 1024.) as usize, Ordering::SeqCst);
    }
    log::info!(
        "RELAY_QUOTA_MB: {}Mb",
        QUOTA_BYTES.load(Ordering::SeqCst) as f64 / 1024. / 1024.
    );
}

async fn check_cmd(cmd: &str, limiter: Limiter) -> String {
    use std::fmt::Write;

    let mut res = "".to_owned();
    let mut fds = cmd.trim().split(' ');
    match fds.next() {
        Some("h") => {
            res = format!(
                "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
                "blacklist-add(ba) <ip>",
                "blacklist-remove(br) <ip>",
                "blacklist(b) <ip>",
                "blocklist-add(Ba) <ip>",
                "blocklist-remove(Br) <ip>",
                "blocklist(B) <ip>",
                "downgrade-threshold(dt) [value]",
                "downgrade-start-check(t) [value(second)]",
                "limit-speed(ls) [value(Mb/s)]",
                "total-bandwidth(tb) [value(Mb/s)]",
                "single-bandwidth(sb) [value(Mb/s)]",
                "usage(u)",
                "quota(q) [value(Mb)]",
                "ip-usage(uip) [ip]",
                "reset-usage(ru) <ip|all>"
            )
        }
        Some("blacklist-add" | "ba") => {
            if let Some(ip) = fds.next() {
                for ip in ip.split('|') {
                    BLACKLIST.write().await.insert(ip.to_owned());
                }
            }
        }
        Some("blacklist-remove" | "br") => {
            if let Some(ip) = fds.next() {
                if ip == "all" {
                    BLACKLIST.write().await.clear();
                } else {
                    for ip in ip.split('|') {
                        BLACKLIST.write().await.remove(ip);
                    }
                }
            }
        }
        Some("blacklist" | "b") => {
            if let Some(ip) = fds.next() {
                res = format!("{}\n", BLACKLIST.read().await.get(ip).is_some());
            } else {
                for ip in BLACKLIST.read().await.clone().into_iter() {
                    let _ = writeln!(res, "{ip}");
                }
            }
        }
        Some("blocklist-add" | "Ba") => {
            if let Some(ip) = fds.next() {
                for ip in ip.split('|') {
                    BLOCKLIST.write().await.insert(ip.to_owned());
                }
            }
        }
        Some("blocklist-remove" | "Br") => {
            if let Some(ip) = fds.next() {
                if ip == "all" {
                    BLOCKLIST.write().await.clear();
                } else {
                    for ip in ip.split('|') {
                        BLOCKLIST.write().await.remove(ip);
                    }
                }
            }
        }
        Some("blocklist" | "B") => {
            if let Some(ip) = fds.next() {
                res = format!("{}\n", BLOCKLIST.read().await.get(ip).is_some());
            } else {
                for ip in BLOCKLIST.read().await.clone().into_iter() {
                    let _ = writeln!(res, "{ip}");
                }
            }
        }
        Some("downgrade-threshold" | "dt") => {
            if let Some(v) = fds.next() {
                if let Ok(v) = v.parse::<f64>() {
                    if v > 0. {
                        DOWNGRADE_THRESHOLD_100.store((v * 100.) as _, Ordering::SeqCst);
                    }
                }
            } else {
                res = format!(
                    "{}\n",
                    DOWNGRADE_THRESHOLD_100.load(Ordering::SeqCst) as f64 / 100.
                );
            }
        }
        Some("downgrade-start-check" | "t") => {
            if let Some(v) = fds.next() {
                if let Ok(v) = v.parse::<usize>() {
                    if v > 0 {
                        DOWNGRADE_START_CHECK.store(v * 1000, Ordering::SeqCst);
                    }
                }
            } else {
                res = format!("{}s\n", DOWNGRADE_START_CHECK.load(Ordering::SeqCst) / 1000);
            }
        }
        Some("limit-speed" | "ls") => {
            if let Some(v) = fds.next() {
                if let Ok(v) = v.parse::<f64>() {
                    if v > 0. {
                        LIMIT_SPEED.store((v * 1024. * 1024.) as _, Ordering::SeqCst);
                    }
                }
            } else {
                res = format!(
                    "{}Mb/s\n",
                    LIMIT_SPEED.load(Ordering::SeqCst) as f64 / 1024. / 1024.
                );
            }
        }
        Some("total-bandwidth" | "tb") => {
            if let Some(v) = fds.next() {
                if let Ok(v) = v.parse::<f64>() {
                    if v > 0. {
                        TOTAL_BANDWIDTH.store((v * 1024. * 1024.) as _, Ordering::SeqCst);
                        limiter.set_speed_limit(TOTAL_BANDWIDTH.load(Ordering::SeqCst) as _);
                    }
                }
            } else {
                res = format!(
                    "{}Mb/s\n",
                    TOTAL_BANDWIDTH.load(Ordering::SeqCst) as f64 / 1024. / 1024.
                );
            }
        }
        Some("single-bandwidth" | "sb") => {
            if let Some(v) = fds.next() {
                if let Ok(v) = v.parse::<f64>() {
                    if v > 0. {
                        SINGLE_BANDWIDTH.store((v * 1024. * 1024.) as _, Ordering::SeqCst);
                    }
                }
            } else {
                res = format!(
                    "{}Mb/s\n",
                    SINGLE_BANDWIDTH.load(Ordering::SeqCst) as f64 / 1024. / 1024.
                );
            }
        }
        Some("usage" | "u") => {
            let mut tmp: Vec<(String, Usage)> = USAGE
                .read()
                .await
                .iter()
                .map(|x| (x.0.clone(), *x.1))
                .collect();
            tmp.sort_by(|a, b| ((b.1).1).partial_cmp(&(a.1).1).unwrap());
            for (ip, (elapsed, total, highest, speed)) in tmp {
                if elapsed == 0 {
                    continue;
                }
                let _ = writeln!(
                    res,
                    "{}: {}s {:.2}MB {}kb/s {}kb/s {}kb/s",
                    ip,
                    elapsed / 1000,
                    total as f64 / 1024. / 1024. / 8.,
                    highest,
                    total / elapsed,
                    speed
                );
            }
        }
        Some("quota" | "q") => {
            if let Some(v) = fds.next() {
                if let Ok(v) = v.parse::<f64>() {
                    if v > 0. {
                        QUOTA_BYTES.store((v * 1024. * 1024.) as usize, Ordering::SeqCst);
                    } else {
                        QUOTA_BYTES.store(0, Ordering::SeqCst);
                    }
                }
            } else {
                res = format!(
                    "{}Mb\n",
                    QUOTA_BYTES.load(Ordering::SeqCst) as f64 / 1024. / 1024.
                );
            }
        }
        Some("ip-usage" | "uip") => {
            let arg = fds.next();
            let tmp: Vec<(String, u64)> = IP_USAGE
                .read()
                .await
                .iter()
                .filter(|(ip, _)| arg.map(|a| a == ip.as_str()).unwrap_or(true))
                .map(|(ip, total)| (ip.clone(), *total))
                .collect();
            for (ip, total) in tmp {
                let _ = writeln!(res, "{}: {:.2}MB ({} bytes)", ip, total as f64 / 1024. / 1024., total);
            }
        }
        Some("reset-usage" | "ru") => {
            if let Some(ip) = fds.next() {
                if ip == "all" {
                    IP_USAGE.write().await.clear();
                } else {
                    IP_USAGE.write().await.remove(ip);
                }
            }
        }
        _ => {}
    }
    res
}

async fn io_loop(
    listener: TcpListener,
    listener2: TcpListener,
    listener_console: Option<TcpListener>,
    key: &str,
) {
    check_params();
    let limiter = <Limiter>::new(TOTAL_BANDWIDTH.load(Ordering::SeqCst) as _);
    loop {
        tokio::select! {
            res = listener.accept() => {
                match res {
                    Ok((stream, addr))  => {
                        stream.set_nodelay(true).ok();
                        handle_connection(stream, addr, &limiter, key, false).await;
                    }
                    Err(err) => {
                       log::error!("listener.accept failed: {}", err);
                       break;
                    }
                }
            }
            res = listener2.accept() => {
                match res {
                    Ok((stream, addr))  => {
                        stream.set_nodelay(true).ok();
                        handle_connection(stream, addr, &limiter, key, true).await;
                    }
                    Err(err) => {
                       log::error!("listener2.accept failed: {}", err);
                       break;
                    }
                }
            }
            res = crate::common::accept_or_pending(listener_console.as_ref()) => {
                match res {
                    Ok((stream, addr))  => {
                        stream.set_nodelay(true).ok();
                        handle_connection(stream, addr, &limiter, key, false).await;
                    }
                    Err(err) => {
                       log::error!("console listener.accept failed: {}", err);
                       break;
                    }
                }
            }
        }
    }
}

/// Accepts a relay connection and routes loopback console requests separately.
async fn handle_connection(
    stream: TcpStream,
    addr: SocketAddr,
    limiter: &Limiter,
    key: &str,
    ws: bool,
) {
    let ip = hbb_common::try_into_v4(addr).ip();
    if !ws && ip.is_loopback() {
        let limiter = limiter.clone();
        tokio::spawn(async move {
            let mut stream = stream;
            let mut buffer = [0; 1024];
            if let Ok(Ok(n)) = timeout(1000, stream.read(&mut buffer[..])).await {
                if let Ok(data) = std::str::from_utf8(&buffer[..n]) {
                    let res = check_cmd(data, limiter).await;
                    if let Err(err) = timeout(1000, stream.write_all(res.as_bytes()))
                        .await
                        .unwrap_or_else(|elapsed| Err(elapsed.into()))
                    {
                        log::warn!("Failed to send the console reply: {err}");
                    }
                }
            }
        });
        return;
    }
    if !CONN_RATE_LIMITER.allow(ip) {
        log::warn!("Relay connection rate limit exceeded for {}", ip);
        return;
    }
    let ip = ip.to_string();
    let reported = addr.ip().to_string();
    let listed = |list: &HashSet<String>| list.contains(&ip) || list.contains(&reported);
    if listed(&*BLOCKLIST.read().await) {
        log::info!("{} blocked", ip);
        return;
    }
    let key = key.to_owned();
    let limiter = limiter.clone();
    tokio::spawn(async move {
        allow_err!(make_pair(stream, addr, &key, limiter, ws).await);
    });
}

/// Prepares a TCP or WebSocket relay stream and begins pairing.
async fn make_pair(
    stream: TcpStream,
    mut addr: SocketAddr,
    key: &str,
    limiter: Limiter,
    ws: bool,
) -> ResultType<()> {
    if ws {
        use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
        let callback = |req: &Request, response: Response| {
            let headers = req.headers();
            // X-Real-IP / X-Forwarded-For are trusted as-is so that the real
            // client IP is preserved when the WebSocket port runs behind a
            // reverse proxy (WSS). They are NOT validated: anyone who can reach
            // this port directly can spoof an arbitrary IP, bypassing IP-based
            // rate limiting / blocking and corrupting logged IPs. Do not expose
            // the WebSocket port directly to untrusted networks; only the
            // reverse proxy, which overwrites these headers, should be able to
            // connect to it.
            // https://github.com/rustdesk/rustdesk-server/issues/634
            let real_ip = headers
                .get("X-Real-IP")
                .or_else(|| headers.get("X-Forwarded-For"))
                .and_then(|header_value| header_value.to_str().ok());
            if let Some(ip) = real_ip {
                if let Ok(ip) = ip.parse() {
                    addr = SocketAddr::new(ip, addr.port());
                }
            }
            Ok(response)
        };
        // The message bound is set in make_pair_, once the handshake is done.
        let ws_config = tungstenite::protocol::WebSocketConfig::default()
            .read_buffer_size(WS_BUFFER_SIZE)
            .write_buffer_size(WS_BUFFER_SIZE);
        let ws_stream = timeout(
            30_000,
            tokio_tungstenite::accept_hdr_async_with_config(stream, callback, Some(ws_config)),
        )
        .await??;
        make_pair_(ws_stream, addr, key, limiter).await;
    } else {
        make_pair_(FramedStream::from(stream, addr), addr, key, limiter).await;
    }
    Ok(())
}

/// Checks a configured relay key and pairs a request with a waiting connection.
async fn make_pair_(stream: impl StreamTrait, addr: SocketAddr, key: &str, limiter: Limiter) {
    let mut stream = stream;
    stream.set_max_packet_length(MAX_RELAY_REQUEST_LEN);
    if let Ok(Some(Ok(bytes))) = timeout(30_000, stream.recv()).await {
        if let Ok(msg_in) = RendezvousMessage::parse_from_bytes(&bytes) {
            if let Some(rendezvous_message::Union::RequestRelay(rf)) = msg_in.union {
                if !key.is_empty() && rf.licence_key != key {
                    log::warn!("Relay authentication failed from {} - invalid key", addr);
                    return;
                }
                if !rf.uuid.is_empty() {
                    let quota = QUOTA_BYTES.load(Ordering::SeqCst) as u64;
                    if quota > 0 {
                        let ip_key = hbb_common::try_into_v4(addr).ip().to_string();
                        let used = IP_USAGE
                            .read()
                            .await
                            .get(&ip_key)
                            .copied()
                            .unwrap_or(0);
                        if used >= quota {
                            log::warn!(
                                "Relay quota exceeded for {} ({} >= {} bytes), refusing {}",
                                ip_key,
                                used,
                                quota,
                                addr
                            );
                            return;
                        }
                    }
                    let mut peers = PEERS.lock().await;
                    if let Some((_, mut peer, peer_addr, peer_id)) = peers.remove(&rf.uuid) {
                        drop(peers);
                        log::info!("Relayrequest {} from {} got paired", rf.uuid, addr);
                        let id = format!("{}:{}", addr.ip(), addr.port());
                        USAGE.write().await.insert(id.clone(), Default::default());
                        if !stream.is_ws() && !peer.is_ws() {
                            peer.set_raw();
                            stream.set_raw();
                            log::info!("Both are raw");
                        } else {
                            // A leg that stays framed now carries session data.
                            peer.set_max_packet_length(usize::MAX);
                            stream.set_max_packet_length(usize::MAX);
                        }
                        let (cancel_tx, cancel_rx) = watch::channel(false);
                        let bytes = Arc::new(AtomicU64::new(0));
                        SESSIONS.write().await.insert(
                            rf.uuid.clone(),
                            Arc::new(RelaySessionHandle {
                                uuid: rf.uuid.clone(),
                                id_a: peer_id,
                                id_b: rf.id.clone(),
                                client_a: peer_addr,
                                client_b: addr,
                                started_at: crate::common::now(),
                                bytes: bytes.clone(),
                                cancel: cancel_tx,
                            }),
                        );
                        if let Err(err) = relay(
                            addr,
                            &mut stream,
                            &mut peer,
                            limiter,
                            id.clone(),
                            cancel_rx,
                            bytes,
                        )
                        .await
                        {
                            log::info!("Relay of {} closed: {}", addr, err);
                        } else {
                            log::info!("Relay of {} closed", addr);
                        }
                        SESSIONS.write().await.remove(&rf.uuid);
                        USAGE.write().await.remove(&id);
                    } else {
                        log::info!("New relay request {} from {}", rf.uuid, addr);
                        let generation = Arc::new(());
                        peers.insert(
                            rf.uuid.clone(),
                            (generation.clone(), Box::new(stream), addr, rf.id.clone()),
                        );
                        drop(peers);
                        sleep(30.).await;
                        expire_waiter(&mut *PEERS.lock().await, &rf.uuid, &generation);
                    }
                }
            }
        }
    }
}

/// Removes a waiting connection only if it still owns the requested pair ID.
fn expire_waiter(peers: &mut HashMap<String, WaitingPeer>, id: &str, generation: &Arc<()>) {
    if peers.get(id).map(|(current, _, _, _)| Arc::ptr_eq(current, generation)).unwrap_or(false) {
        peers.remove(id);
    }
}

/// Resolves when the admin terminates the session. Drops the receiver otherwise.
async fn wait_cancel(mut rx: watch::Receiver<bool>) {
    loop {
        match rx.changed().await {
            Ok(()) if *rx.borrow() => return,
            Ok(()) => continue,
            Err(_) => std::future::pending::<()>().await,
        }
    }
}

/// Forwards traffic in both directions while enforcing relay limits and timeouts.
async fn relay(
    addr: SocketAddr,
    stream: &mut impl StreamTrait,
    peer: &mut Box<dyn StreamTrait>,
    total_limiter: Limiter,
    id: String,
    cancel: watch::Receiver<bool>,
    session_bytes: Arc<AtomicU64>,
) -> ResultType<()> {
    let ip = addr.ip().to_string();
    // The dual-stack listener reports an IPv4 client as ::ffff:a.b.c.d; lists may hold either form.
    let unmapped = hbb_common::try_into_v4(addr).ip().to_string();
    let listed = |list: &HashSet<String>| list.contains(&ip) || list.contains(&unmapped);
    let mut tm = std::time::Instant::now();
    let mut elapsed = 0;
    let mut total = 0;
    let mut last_total = 0usize;
    let mut total_s = 0;
    let mut highest_s = 0;
    let mut downgrade: bool = false;
    let mut blacked: bool = false;
    let sb = SINGLE_BANDWIDTH.load(Ordering::SeqCst) as f64;
    let limiter = <Limiter>::new(sb);
    let blacklist_limiter = <Limiter>::new(LIMIT_SPEED.load(Ordering::SeqCst) as _);
    let downgrade_threshold =
        (sb * DOWNGRADE_THRESHOLD_100.load(Ordering::SeqCst) as f64 / 100. / 1000.) as usize; // in bit/ms
    let mut timer = interval(Duration::from_secs(3));
    let mut last_recv_time = std::time::Instant::now();
    loop {
        tokio::select! {
            res = peer.recv() => {
                if let Some(Ok(bytes)) = res {
                    last_recv_time = std::time::Instant::now();
                    let nb = bytes.len() * 8;
                    if blacked || downgrade {
                        blacklist_limiter.consume(nb).await;
                    } else {
                        limiter.consume(nb).await;
                    }
                    total_limiter.consume(nb).await;
                    total += nb;
                    total_s += nb;
                    if !bytes.is_empty() {
                        timeout(30_000, stream.send_raw(bytes.into())).await??;
                    }
                } else {
                    break;
                }
            },
            res = stream.recv() => {
                if let Some(Ok(bytes)) = res {
                    last_recv_time = std::time::Instant::now();
                    let nb = bytes.len() * 8;
                    if blacked || downgrade {
                        blacklist_limiter.consume(nb).await;
                    } else {
                        limiter.consume(nb).await;
                    }
                    total_limiter.consume(nb).await;
                    total += nb;
                    total_s += nb;
                    if !bytes.is_empty() {
                        timeout(30_000, peer.send_raw(bytes.into())).await??;
                    }
                } else {
                    break;
                }
            },
            _ = timer.tick() => {
                if last_recv_time.elapsed().as_secs() > 30 {
                    bail!("Timeout");
                }
            },
            _ = wait_cancel(cancel.clone()) => {
                log::info!("Relay {} terminated by admin", id);
                break;
            }
        }

        let n = tm.elapsed().as_millis() as usize;
        if n >= 1_000 {
            if listed(&*BLOCKLIST.read().await) {
                log::info!("{} blocked", ip);
                break;
            }
            blacked = listed(&*BLACKLIST.read().await);
            tm = std::time::Instant::now();
            let speed = total_s / n;
            if speed > highest_s {
                highest_s = speed;
            }
            elapsed += n;
            USAGE.write().await.insert(
                id.clone(),
                (elapsed as _, total as _, highest_s as _, speed as _),
            );
            session_bytes.store((total / 8) as u64, Ordering::Relaxed);
            let delta = (total - last_total) as u64;
            last_total = total;
            if delta > 0 {
                let mut ip_usage = IP_USAGE.write().await;
                let used = ip_usage.entry(unmapped.clone()).or_insert(0);
                *used = used.saturating_add(delta);
                let used_now = *used;
                drop(ip_usage);
                let quota = QUOTA_BYTES.load(Ordering::SeqCst) as u64;
                if quota > 0 && used_now >= quota {
                    log::info!(
                        "Relay quota exceeded for {} ({} >= {} bytes), closing relay",
                        unmapped,
                        used_now,
                        quota
                    );
                    break;
                }
            }
            total_s = 0;
            if elapsed > DOWNGRADE_START_CHECK.load(Ordering::SeqCst)
                && !downgrade
                && total > elapsed * downgrade_threshold
            {
                downgrade = true;
                log::info!(
                    "Downgrade {}, exceed downgrade threshold {}bit/ms in {}ms",
                    id,
                    downgrade_threshold,
                    elapsed
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestStream {
        data: Option<BytesMut>,
        blocked: bool,
    }

    #[async_trait]
    impl StreamTrait for TestStream {
        /// Provides the test stream receive behavior.
        async fn recv(&mut self) -> Option<Result<BytesMut, Error>> {
            match self.data.take() {
                Some(data) => Some(Ok(data)),
                None => std::future::pending().await,
            }
        }
        /// Simulates a relay write for the test stream.
        async fn send_raw(&mut self, _: Bytes) -> ResultType<()> {
            if self.blocked { std::future::pending().await } else { Ok(()) }
        }
        /// Uses non-WebSocket framing for the test stream.
        fn is_ws(&self) -> bool { false }
        /// Leaves the test stream unchanged when raw mode is requested.
        fn set_raw(&mut self) {}
        fn set_max_packet_length(&mut self, _: usize) {}
    }

    /// Checks that a blocked relay write ends with a timeout in the selected direction.
    async fn check_blocked_send(from_peer: bool) {
        let mut stream = TestStream {
            data: if from_peer { None } else { Some(BytesMut::from(&b"x"[..])) },
            blocked: from_peer,
        };
        let mut peer: Box<dyn StreamTrait> = Box::new(TestStream {
            data: if from_peer { Some(BytesMut::from(&b"x"[..])) } else { None },
            blocked: !from_peer,
        });
        let result = timeout(35_000, relay(
            "127.0.0.1:1".parse().unwrap(), &mut stream, &mut peer,
            Limiter::new(1_000_000.), "blocked-send-test".to_owned(),
            watch::channel(false).1, Arc::new(AtomicU64::new(0)),
        )).await.expect("a blocked relay write must finish within its deadline");
        let error = result.expect_err("the blocked write must fail");
        assert!(error.downcast_ref::<tokio::time::error::Elapsed>().is_some());
    }

    /// Checks that stalled writes time out in either relay direction.
    #[tokio::test]
    async fn blocked_writes_in_both_directions_time_out() {
        tokio::join!(check_blocked_send(false), check_blocked_send(true));
    }

    #[tokio::test]
    async fn admin_terminate_lists_and_closes_active_session() {
        let uuid = "test-terminate-session";
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let bytes = Arc::new(AtomicU64::new(0));
        SESSIONS.write().await.insert(
            uuid.to_owned(),
            Arc::new(RelaySessionHandle {
                uuid: uuid.to_owned(),
                id_a: "peer-a".to_owned(),
                id_b: "peer-b".to_owned(),
                client_a: "192.0.2.1:1000".parse().unwrap(),
                client_b: "198.51.100.2:2000".parse().unwrap(),
                started_at: crate::common::now(),
                bytes: bytes.clone(),
                cancel: cancel_tx,
            }),
        );
        let list = list_sessions().await;
        let view = list.iter().find(|s| s.uuid == uuid).expect("session listed");
        assert_eq!(view.id_a, "peer-a");
        assert_eq!(view.id_b, "peer-b");
        assert_eq!(view.client_a, "192.0.2.1:1000");
        assert_eq!(view.client_b, "198.51.100.2:2000");
        assert_eq!(view.bytes, 0);

        let mut stream = TestStream {
            data: None,
            blocked: false,
        };
        let mut peer: Box<dyn StreamTrait> = Box::new(TestStream {
            data: None,
            blocked: false,
        });
        let relay_fut = relay(
            "192.0.2.10:1".parse().unwrap(),
            &mut stream,
            &mut peer,
            Limiter::new(1_000_000.),
            "test-terminate".to_owned(),
            cancel_rx,
            bytes,
        );
        let terminate_fut = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(terminate_session(uuid).await);
        };
        let (result, _) = tokio::join!(relay_fut, terminate_fut);
        assert!(result.is_ok(), "relay returned error: {result:?}");
        SESSIONS.write().await.remove(uuid);
        assert!(!terminate_session(uuid).await);
    }

    #[tokio::test]
    async fn only_a_blocklisted_ipv4_client_on_the_dual_stack_listener_is_cut_off() {
        // The plain form is what `ba` is usually given; the mapped one is what `usage` shows.
        // A client not listed must outlive the first list check, which runs at 3 s.
        for (entry, client, cut_off) in [
            ("192.0.2.55", "[::ffff:192.0.2.55]:1", true),
            ("::ffff:192.0.2.55", "[::ffff:192.0.2.55]:1", true),
            ("192.0.2.55", "[::ffff:192.0.2.56]:1", false),
        ] {
            BLOCKLIST.write().await.insert(entry.to_owned());
            let mut stream = TestStream {
                data: None,
                blocked: false,
            };
            let mut peer: Box<dyn StreamTrait> = Box::new(TestStream {
                data: None,
                blocked: false,
            });
            let result = timeout(
                if cut_off { 10_000 } else { 4_000 },
                relay(
                    client.parse().unwrap(),
                    &mut stream,
                    &mut peer,
                    Limiter::new(1_000_000.),
                    "blocklist-test".to_owned(),
                    watch::channel(false).1,
                    Arc::new(AtomicU64::new(0)),
                ),
            )
            .await;
            BLOCKLIST.write().await.remove(entry);
            assert!(
                matches!((cut_off, &result), (true, Ok(Ok(()))) | (false, Err(_))),
                "client {client}, blocklist entry {entry}: {result:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_client_blocklisted_in_either_form_is_refused_at_accept() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        for (entry, refused) in [
            ("192.0.2.57", true),
            ("::ffff:192.0.2.57", true),
            ("192.0.2.58", false),
        ] {
            BLOCKLIST.write().await.insert(entry.to_owned());
            let mut client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let addr = "[::ffff:192.0.2.57]:1".parse().unwrap();
            handle_connection(stream, addr, &Limiter::new(1_000_000.), "", false).await;
            BLOCKLIST.write().await.remove(entry);
            let read = timeout(1_000, client.read(&mut [0; 1])).await;
            assert!(
                matches!((refused, &read), (true, Ok(Ok(0))) | (false, Err(_))),
                "blocklist entry {entry}: {read:?}"
            );
        }
    }
}

/// Snapshot of active paired relay sessions for the admin API and UI.
pub(crate) async fn list_sessions() -> Vec<RelaySessionView> {
    let now = crate::common::now();
    let map = SESSIONS.read().await;
    let mut out: Vec<RelaySessionView> = map
        .values()
        .map(|s| RelaySessionView {
            uuid: s.uuid.clone(),
            id_a: s.id_a.clone(),
            id_b: s.id_b.clone(),
            client_a: s.client_a.to_string(),
            client_b: s.client_b.to_string(),
            started_at: s.started_at,
            duration_secs: now.saturating_sub(s.started_at),
            bytes: s.bytes.load(Ordering::Relaxed),
        })
        .collect();
    out.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    out
}

/// Requests termination of an active session by uuid. Returns false when unknown.
pub(crate) async fn terminate_session(uuid: &str) -> bool {
    let map = SESSIONS.read().await;
    match map.get(uuid) {
        Some(s) => s.cancel.send(true).is_ok(),
        None => false,
    }
}

/// Returns the configured relay key or resolves a signing key to its public value.
fn get_server_sk(key: &str) -> ResultType<String> {
    let mut key = key.to_owned();
    if let Ok(sk) = base64::decode(&key) {
        if sk.len() == sign::SECRETKEYBYTES {
            log::info!("The key is a crypto private key");
            key = base64::encode(&sk[(sign::SECRETKEYBYTES / 2)..]);
        }
    }

    if key == "-" || key == "_" {
        let (pk, _) = crate::common::gen_sk(300)?;
        key = pk;
    }

    if !key.is_empty() {
        log::info!("Key: {}", key);
    }

    Ok(key)
}

#[async_trait]
trait StreamTrait: Send + Sync + 'static {
    async fn recv(&mut self) -> Option<Result<BytesMut, Error>>;
    async fn send_raw(&mut self, bytes: Bytes) -> ResultType<()>;
    fn is_ws(&self) -> bool;
    fn set_raw(&mut self);
    fn set_max_packet_length(&mut self, n: usize);
}

#[async_trait]
impl StreamTrait for FramedStream {
    async fn recv(&mut self) -> Option<Result<BytesMut, Error>> {
        self.next().await
    }

    async fn send_raw(&mut self, bytes: Bytes) -> ResultType<()> {
        self.send_bytes(bytes).await
    }

    fn is_ws(&self) -> bool {
        false
    }

    fn set_raw(&mut self) {
        self.set_raw();
    }

    fn set_max_packet_length(&mut self, n: usize) {
        self.codec_mut().set_max_packet_length(n);
    }
}

#[async_trait]
impl StreamTrait for tokio_tungstenite::WebSocketStream<TcpStream> {
    async fn recv(&mut self) -> Option<Result<BytesMut, Error>> {
        if let Some(msg) = self.next().await {
            match msg {
                Ok(msg) => {
                    match msg {
                        tungstenite::Message::Binary(bytes) => {
                            Some(Ok(bytes[..].into())) // to-do: poor performance
                        }
                        _ => Some(Ok(BytesMut::new())),
                    }
                }
                Err(err) => Some(Err(Error::new(std::io::ErrorKind::Other, err.to_string()))),
            }
        } else {
            None
        }
    }

    async fn send_raw(&mut self, bytes: Bytes) -> ResultType<()> {
        Ok(self.send(tungstenite::Message::Binary(bytes)).await?)
    }

    fn is_ws(&self) -> bool {
        true
    }

    fn set_raw(&mut self) {}

    fn set_max_packet_length(&mut self, n: usize) {
        self.set_config(|c| {
            c.max_message_size = Some(n.min(WS_DEFAULT_MAX_MESSAGE_SIZE));
            c.max_frame_size = Some(n.min(WS_DEFAULT_MAX_FRAME_SIZE));
        });
    }
}

#[cfg(test)]
mod message_size_tests {
    use super::*;
    use hbb_common::{bytes_codec::BytesCodec, tokio_util::codec::Encoder};

    async fn serve_one(ws: bool) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (stream, addr) = listener.accept().await.unwrap();
            allow_err!(make_pair(stream, addr, "", <Limiter>::new(f64::INFINITY), ws).await);
        });
        addr
    }

    fn relay_request(uuid: &str) -> Vec<u8> {
        let mut msg = RendezvousMessage::new();
        msg.set_request_relay(RequestRelay {
            uuid: uuid.to_owned(),
            ..Default::default()
        });
        msg.write_to_bytes().unwrap()
    }

    #[hbb_common::tokio::test]
    async fn relay_request_over_the_bound_is_refused_on_its_header() {
        let addr = serve_one(false).await;
        let mut client = TcpStream::connect(addr).await.unwrap();
        let payload_len = MAX_RELAY_REQUEST_LEN + 1;
        let mut frame = BytesMut::new();
        BytesCodec::new()
            .encode(Bytes::from(vec![0u8; payload_len]), &mut frame)
            .unwrap();
        client.write_all(&frame[..frame.len() - payload_len]).await.unwrap();
        let mut byte = [0u8; 1];
        let read = timeout(5_000, client.read(&mut byte))
            .await
            .expect("hbbr waited for the payload of an oversized relay request");
        assert_eq!(read.unwrap(), 0);
    }

    async fn ws_client(addr: SocketAddr) -> tokio_tungstenite::WebSocketStream<TcpStream> {
        let stream = TcpStream::connect(addr).await.unwrap();
        tokio_tungstenite::client_async(format!("ws://{addr}"), stream)
            .await
            .unwrap()
            .0
    }

    #[hbb_common::tokio::test]
    async fn ws_relay_request_over_the_bound_is_refused_on_its_header() {
        let addr = serve_one(true).await;
        let mut ws = ws_client(addr).await;
        let client = ws.get_mut();
        let mut header = vec![0x82, 0xff];
        header.extend_from_slice(&(MAX_RELAY_REQUEST_LEN as u64 + 1).to_be_bytes());
        header.extend_from_slice(&[1, 2, 3, 4]);
        client.write_all(&header).await.unwrap();
        let mut buf = [0u8; 256];
        let closed = timeout(5_000, async {
            while client.read(&mut buf).await.unwrap_or(0) > 0 {}
        })
        .await;
        assert!(closed.is_ok(), "hbbr waited for the payload of an oversized relay request");
    }

    #[hbb_common::tokio::test]
    async fn paired_legs_carry_frames_past_the_relay_request_bound() {
        let uuid = "paired-legs";
        let ws_addr = serve_one(true).await;
        let tcp_addr = serve_one(false).await;
        let mut ws = ws_client(ws_addr).await;
        ws.send(tungstenite::Message::Binary(relay_request(uuid).into()))
            .await
            .unwrap();
        // Park the websocket leg first, so the tcp leg is the one that pairs.
        timeout(5_000, async {
            while !PEERS.lock().await.contains_key(uuid) {
                sleep(0.01).await;
            }
        })
        .await
        .expect("websocket leg never parked");
        let mut tcp = FramedStream::from(TcpStream::connect(tcp_addr).await.unwrap(), tcp_addr);
        tcp.send_bytes(relay_request(uuid).into()).await.unwrap();
        let big = vec![7u8; MAX_RELAY_REQUEST_LEN * 2];
        tcp.send_bytes(big.clone().into()).await.unwrap();
        let got = timeout(5_000, ws.next())
            .await
            .expect("relay did not forward the tcp frame")
            .expect("relay closed the websocket leg")
            .unwrap();
        assert_eq!(got.into_data(), big);
        ws.send(tungstenite::Message::Binary(big.clone().into()))
            .await
            .unwrap();
        let got = tcp
            .next_timeout(5_000)
            .await
            .expect("relay did not forward the websocket message")
            .unwrap();
        assert_eq!(&got[..], &big[..]);
    }
}

#[cfg(test)]
mod waiter_tests {
    use super::*;

    struct TestStream;

    #[async_trait]
    impl StreamTrait for TestStream {
        /// Provides the test stream receive behavior.
        async fn recv(&mut self) -> Option<Result<BytesMut, Error>> { None }
        /// Simulates a relay write for the test stream.
        async fn send_raw(&mut self, _: Bytes) -> ResultType<()> { Ok(()) }
        /// Uses non-WebSocket framing for the test stream.
        fn is_ws(&self) -> bool { false }
        /// Leaves the test stream unchanged when raw mode is requested.
        fn set_raw(&mut self) {}
        fn set_max_packet_length(&mut self, _: usize) {}
    }

    /// Checks that an old timeout cannot remove a replacement waiter.
    #[test]
    fn old_waiter_cannot_expire_a_reused_pair_id() {
        let old = Arc::new(());
        let current = Arc::new(());
        let mut peers: HashMap<String, WaitingPeer> = HashMap::new();
        peers.insert(
            "pair".to_owned(),
            (
                current.clone(),
                Box::new(TestStream),
                "127.0.0.1:1".parse().unwrap(),
                String::new(),
            ),
        );
        expire_waiter(&mut peers, "pair", &old);
        assert!(peers.contains_key("pair"));
        expire_waiter(&mut peers, "pair", &current);
        assert!(!peers.contains_key("pair"));
    }
}
