use axum::{
    extract::{Extension, Path},
    http::StatusCode,
    response::{Html, Json},
    routing::{get, post},
    Router, TypedHeader,
};
use axum::headers::{authorization::Bearer, Authorization};
use hbb_common::futures_util::StreamExt;
use hbb_common::log;
use hbb_common::tokio::net::TcpListener;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use crate::peer::{PeerMap, PeerSummary, REG_TIMEOUT_SECS};
use crate::rendezvous_server::{
    admin_always_use_relay, admin_set_always_use_relay,
};

/// Default bind for the admin API: localhost only, so it is not reachable from
/// the network unless the operator explicitly sets `ADMIN_BIND`.
const DEFAULT_ADMIN_BIND: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

#[derive(Clone)]
pub(crate) struct AdminState {
    pub pm: PeerMap,
    pub api_key: String,
    pub relay_servers: Arc<Vec<String>>,
    pub relay_admin_url: String,
}

pub(crate) async fn start(port: u16, state: AdminState) -> std::io::Result<()> {
    let bind = {
        let raw = crate::common::get_arg("ADMIN_BIND");
        if raw.trim().is_empty() {
            DEFAULT_ADMIN_BIND
        } else {
            raw.trim().parse::<IpAddr>().map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("invalid ADMIN_BIND: {e}"),
                )
            })?
        }
    };
    let addr = SocketAddr::new(bind, port);

    let make_app = move || {
        Router::new()
            .route("/", get(index))
            .route("/index.html", get(index))
            .route("/api/peers", get(list_peers))
            .route("/api/peers/:id", get(get_peer))
            .route("/api/sessions", get(list_sessions))
            .route("/api/sessions/:uuid/terminate", post(terminate_session))
            .route("/api/config", get(get_config))
            .route(
                "/api/config/always-use-relay",
                post(set_always_use_relay),
            )
            .layer(Extension(state.clone()))
            .into_make_service()
    };

    let cert = crate::common::get_arg_opt("ADMIN_TLS_CERT").filter(|v| !v.is_empty());
    let key = crate::common::get_arg_opt("ADMIN_TLS_KEY").filter(|v| !v.is_empty());

    match (cert, key) {
        (Some(cert_path), Some(key_path)) => {
            let config = load_tls_config(&cert_path, &key_path)?;
            let tls_acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
            let listener = TcpListener::bind(addr).await?;
            log::info!("Admin API (HTTPS) listening on {addr}");
            let stream = hbb_common::futures_util::stream::unfold(listener, |listener| async move {
                match listener.accept().await {
                    Ok((stream, _)) => Some((Ok::<_, std::io::Error>(stream), listener)),
                    Err(e) => Some((Err(e), listener)),
                }
            });
            let stream = Box::pin(stream.then(move |res| {
                let acceptor = tls_acceptor.clone();
                async move {
                    match res {
                        Ok(stream) => acceptor
                            .accept(stream)
                            .await
                            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e)),
                        Err(e) => Err(e),
                    }
                }
            }).filter_map(|res| async move {
                // hyper treats any Err item from the accept stream as fatal and
                // stops serving, so a client that connects and hangs up before
                // completing the TLS handshake (port scanner, health check,
                // curl with a bad CA) used to kill the whole admin listener
                // until the process restarted. Drop that one connection and
                // keep accepting.
                match res {
                    Ok(stream) => Some(Ok::<_, std::io::Error>(stream)),
                    Err(err) => {
                        log::warn!("admin api: dropping connection: {err}");
                        None
                    }
                }
            }));
            let acceptor = hyper::server::accept::from_stream(stream);
            axum::Server::builder(acceptor)
                .serve(make_app())
                .await
                .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
        }
        _ => {
            log::warn!(
                "Admin API running without TLS on {addr}; bind to localhost or use ADMIN_TLS_CERT/ADMIN_TLS_KEY (or a TLS reverse proxy)."
            );
            axum::Server::bind(&addr)
                .serve(make_app())
                .await
                .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
        }
    }
    Ok(())
}

fn load_tls_config(cert_path: &str, key_path: &str) -> std::io::Result<rustls::ServerConfig> {
    let cert_file = std::fs::File::open(cert_path).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("cannot open cert {cert_path}: {e}"),
        )
    })?;
    let certs = rustls_pemfile::certs(&mut std::io::BufReader::new(cert_file))
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?
        .into_iter()
        .map(rustls::Certificate)
        .collect::<Vec<_>>();

    let key_file = std::fs::File::open(key_path).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("cannot open key {key_path}: {e}"),
        )
    })?;
    let keys = rustls_pemfile::pkcs8_private_keys(&mut std::io::BufReader::new(key_file))
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    let key = keys.into_iter().next().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "no private key found")
    })?;

    let config = rustls::ServerConfig::builder()
        .with_safe_defaults()
        .with_no_client_auth()
        .with_single_cert(certs, rustls::PrivateKey(key))
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    Ok(config)
}

fn check_auth(token: &str, api_key: &str) -> Result<(), StatusCode> {
    if token == api_key {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn list_peers(
    TypedHeader(Authorization(bearer)): TypedHeader<Authorization<Bearer>>,
    Extension(state): Extension<AdminState>,
) -> Result<Json<Vec<PeerSummary>>, StatusCode> {
    check_auth(bearer.token(), &state.api_key)?;
    Ok(Json(state.pm.list_peers().await))
}

async fn get_peer(
    TypedHeader(Authorization(bearer)): TypedHeader<Authorization<Bearer>>,
    Extension(state): Extension<AdminState>,
    Path(id): Path<String>,
) -> Result<Json<PeerSummary>, StatusCode> {
    check_auth(bearer.token(), &state.api_key)?;
    let peer = state.pm.get(&id).await.ok_or(StatusCode::NOT_FOUND)?;
    let p = peer.read().await;
    let elapsed = p.last_reg_time.elapsed().as_secs() as i64;
    Ok(Json(PeerSummary {
        id,
        ip: p.info.ip.clone(),
        online: elapsed < REG_TIMEOUT_SECS,
        last_seen_seconds_ago: elapsed,
    }))
}

fn valid_session_uuid(uuid: &str) -> bool {
    !uuid.is_empty()
        && uuid.len() <= 128
        && uuid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

async fn list_sessions(
    TypedHeader(Authorization(bearer)): TypedHeader<Authorization<Bearer>>,
    Extension(state): Extension<AdminState>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    check_auth(bearer.token(), &state.api_key)?;
    let client = reqwest::Client::builder()
        .build()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let url = format!(
        "{}/api/sessions",
        state.relay_admin_url.trim_end_matches('/')
    );
    let res = client
        .get(url)
        .bearer_auth(&state.api_key)
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    if !res.status().is_success() {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let body = res
        .json::<serde_json::Value>()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    Ok(Json(body))
}

async fn terminate_session(
    TypedHeader(Authorization(bearer)): TypedHeader<Authorization<Bearer>>,
    Extension(state): Extension<AdminState>,
    Path(uuid): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    check_auth(bearer.token(), &state.api_key)?;
    if !valid_session_uuid(&uuid) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let client = reqwest::Client::builder()
        .build()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let url = format!(
        "{}/api/sessions/{}/terminate",
        state.relay_admin_url.trim_end_matches('/'),
        uuid
    );
    let res = client
        .post(url)
        .bearer_auth(&state.api_key)
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    match res.status().as_u16() {
        200..=299 => Ok(Json(serde_json::json!({
            "terminated": true,
            "uuid": uuid
        }))),
        404 => Err(StatusCode::NOT_FOUND),
        _ => Err(StatusCode::BAD_GATEWAY),
    }
}

#[derive(serde::Serialize)]
struct ConfigView {
    relay_servers: Vec<String>,
    always_use_relay: bool,
}

async fn get_config(
    TypedHeader(Authorization(bearer)): TypedHeader<Authorization<Bearer>>,
    Extension(state): Extension<AdminState>,
) -> Result<Json<ConfigView>, StatusCode> {
    check_auth(bearer.token(), &state.api_key)?;
    Ok(Json(ConfigView {
        relay_servers: state.relay_servers.as_ref().clone(),
        always_use_relay: admin_always_use_relay(),
    }))
}

#[derive(serde::Serialize)]
struct ToggleView {
    always_use_relay: bool,
}

async fn set_always_use_relay(
    TypedHeader(Authorization(bearer)): TypedHeader<Authorization<Bearer>>,
    Extension(state): Extension<AdminState>,
    axum::extract::Json(body): axum::extract::Json<serde_json::Value>,
) -> Result<Json<ToggleView>, StatusCode> {
    check_auth(bearer.token(), &state.api_key)?;
    let enabled = body
        .get("enabled")
        .and_then(|value| value.as_bool())
        .ok_or(StatusCode::BAD_REQUEST)?;
    admin_set_always_use_relay(enabled);
    Ok(Json(ToggleView {
        always_use_relay: enabled,
    }))
}


const INDEX_HTML: &str = r##"<!DOCTYPE html>
<html lang="th">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex,nofollow">
<title>RustDesk Server Admin</title>
<style>
:root{--bg:#f4f6f9;--card:#fff;--line:#e3e7ee;--ink:#1b2430;--muted:#66707f;--brand:#1f5fbf;--ok:#1a7f4b;--bad:#c0392b}
*{box-sizing:border-box}
body{margin:0;font:14px/1.5 "Segoe UI",Roboto,system-ui,sans-serif;background:var(--bg);color:var(--ink)}
header{background:#12233b;color:#fff;padding:14px 20px;display:flex;justify-content:space-between;align-items:center;flex-wrap:wrap;gap:8px}
header h1{font-size:16px;margin:0;font-weight:600}
header .host{color:#9fb4d0;font-size:12px}
main{max-width:1100px;margin:20px auto;padding:0 16px}
.card{background:var(--card);border:1px solid var(--line);border-radius:10px;padding:16px 18px;margin-bottom:16px}
.card h2{font-size:13px;margin:0 0 12px;color:var(--muted);text-transform:uppercase;letter-spacing:.6px}
input,button{font:inherit}
input[type=password],input[type=text]{padding:9px 11px;border:1px solid var(--line);border-radius:8px;width:100%;max-width:420px;background:#fff}
button{padding:9px 16px;border:0;border-radius:8px;background:var(--brand);color:#fff;cursor:pointer}
button.ghost{background:#eef1f6;color:var(--ink);border:1px solid var(--line)}
.row{display:flex;gap:10px;align-items:center;flex-wrap:wrap}
table{width:100%;border-collapse:collapse}
th,td{text-align:left;padding:9px 10px;border-bottom:1px solid var(--line);font-size:13px}
th{color:var(--muted);font-weight:600;background:#fafbfd}
.badge{display:inline-block;padding:2px 9px;border-radius:999px;font-size:12px;font-weight:600}
.on{background:#e5f6ec;color:var(--ok)}
.off{background:#fdeceb;color:var(--bad)}
.muted{color:var(--muted)}
.err{color:var(--bad);min-height:18px;font-size:13px}
.stats{display:flex;gap:26px;flex-wrap:wrap}
.stat b{display:block;font-size:22px;font-weight:600}
.switch{position:relative;display:inline-block;width:44px;height:24px}
.switch input{opacity:0;width:0;height:0}
.slider{position:absolute;inset:0;background:#cbd2dc;border-radius:24px;transition:.2s;cursor:pointer}
.slider:before{content:"";position:absolute;height:18px;width:18px;left:3px;top:3px;background:#fff;border-radius:50%;transition:.2s}
input:checked + .slider{background:var(--brand)}
input:checked + .slider:before{transform:translateX(20px)}
#loginView{max-width:470px;margin:60px auto}
footer{color:var(--muted);font-size:12px;text-align:center;margin:26px 0}
code{background:#eef1f6;padding:1px 5px;border-radius:4px}
</style>
</head>
<body>
<header>
  <h1>RustDesk Server Admin</h1>
  <span class="host" id="host"></span>
</header>

<main>
  <section class="card" id="loginView">
    <h2>เข้าสู่ระบบ</h2>
    <div class="row">
      <input type="password" id="key" placeholder="ADMIN_API_KEY" autocomplete="off">
      <button id="loginBtn">เข้าสู่ระบบ</button>
    </div>
    <div class="err" id="loginErr"></div>
    <p class="muted">ค่า key อยู่ใน <code>/opt/rustdesk/.env</code> บรรทัด <code>ADMIN_API_KEY</code>
    ระบบจะจำ key ไว้ใน browser เครื่องนี้เท่านั้น (localStorage) ไม่ได้ส่งเก็บฝั่งเซิร์ฟเวอร์</p>
  </section>

  <section id="appView" hidden>
    <div class="card">
      <div class="row" style="justify-content:space-between">
        <div class="stats">
          <div class="stat"><span class="muted">Peers ทั้งหมด</span><b id="statTotal">-</b></div>
          <div class="stat"><span class="muted">ออนไลน์</span><b id="statOnline">-</b></div>
          <div class="stat"><span class="muted">Sessions</span><b id="statSessions">-</b></div>
          <div class="stat"><span class="muted">อัปเดต</span><b id="statTime">-</b></div>
        </div>
        <div class="row">
          <input type="text" id="search" placeholder="ค้นหา ID หรือ IP" style="max-width:200px">
          <button class="ghost" id="refreshBtn">รีเฟรช</button>
          <button class="ghost" id="logoutBtn">ออกจากระบบ</button>
        </div>
      </div>
    </div>

    <div class="card">
      <h2>การตั้งค่า</h2>
      <div class="row" style="justify-content:space-between">
        <div>
          <div><b>Always use relay</b> <span class="muted">— บังคับทุก session ผ่าน relay</span></div>
          <div class="muted" id="relayServers">relay servers: ...</div>
        </div>
        <label class="switch"><input type="checkbox" id="relayToggle"><span class="slider"></span></label>
      </div>
      <div class="err" id="cfgErr"></div>
    </div>

    <div class="card">
      <h2>Sessions (Relay)</h2>
      <table>
        <thead><tr><th>UUID</th><th>Peer A</th><th>Peer B</th><th>ระยะเวลา</th><th>ข้อมูล</th><th></th></tr></thead>
        <tbody id="sessionRows"><tr><td colspan="6" class="muted">กำลังโหลด...</td></tr></tbody>
      </table>
      <div class="err" id="sessErr"></div>
    </div>

    <div class="card">
      <h2>Peers</h2>
      <table>
        <thead><tr><th>ID</th><th>IP</th><th>สถานะ</th><th>เห็นล่าสุด</th></tr></thead>
        <tbody id="peerRows"><tr><td colspan="4" class="muted">กำลังโหลด...</td></tr></tbody>
      </table>
    </div>
    <div class="err" id="appErr"></div>
  </section>
</main>

<footer>Enhanced RustDesk Server (IDIN9) &middot; REST API: <code>/api/peers</code>, <code>/api/sessions</code>, <code>/api/config</code></footer>

<script>
"use strict";
var key = localStorage.getItem("rd_admin_key") || "";
var timer = null;
function $(id){ return document.getElementById(id); }
function esc(s){ return String(s).replace(/[&<>"]/g, function(c){
  return {"&":"&amp;","<":"&lt;",">":"&gt;","\"":"&quot;"}[c]; }); }
function human(sec){
  sec = Number(sec) || 0;
  if (sec < 60) return sec + " วินาทีที่แล้ว";
  if (sec < 3600) return Math.round(sec/60) + " นาทีที่แล้ว";
  if (sec < 86400) return Math.round(sec/3600) + " ชั่วโมงที่แล้ว";
  return Math.round(sec/86400) + " วันที่แล้ว";
}
function fmtBytes(n){
  n = Number(n) || 0;
  if (n < 1024) return n + " B";
  if (n < 1048576) return (n/1024).toFixed(1) + " KB";
  if (n < 1073741824) return (n/1048576).toFixed(1) + " MB";
  return (n/1073741824).toFixed(2) + " GB";
}
function fmtDuration(sec){
  sec = Number(sec) || 0;
  var h = Math.floor(sec/3600), m = Math.floor((sec%3600)/60), s = Math.floor(sec%60);
  if (h) return h + "h " + m + "m";
  if (m) return m + "m " + s + "s";
  return s + "s";
}
function endpoint(id, addr){
  return (id ? "<b>" + esc(id) + "</b><br>" : "") +
    "<span class=\"muted\">" + esc(addr) + "</span>";
}
async function api(path, opts){
  opts = opts || {};
var headers = Object.assign({}, opts.headers || {}, {"Authorization": ["Bearer", key].join(" ")});
  var res = await fetch(path, Object.assign({}, opts, {headers: headers}));
  if (!res.ok) throw new Error("HTTP " + res.status);
  return res.json();
}
async function loadConfig(){
  var c = await api("/api/config");
  var rs = c.relay_servers || [];
  $("relayServers").textContent = "relay servers: " +
    (rs.length ? rs.join(", ") : "auto (ใช้ address เดียวกับ hbbs port 21117)");
  $("relayToggle").checked = !!c.always_use_relay;
}
async function loadPeers(){
  var q = $("search").value.trim().toLowerCase();
  var peers = await api("/api/peers");
  var rows = peers.filter(function(p){
    return !q || String(p.id).toLowerCase().indexOf(q) >= 0 || String(p.ip).toLowerCase().indexOf(q) >= 0;
  });
  $("statTotal").textContent = peers.length;
  $("statOnline").textContent = peers.filter(function(p){ return p.online; }).length;
  $("statTime").textContent = new Date().toLocaleTimeString();
  if (!rows.length) {
    $("peerRows").innerHTML = "<tr><td colspan=\"4\" class=\"muted\">ไม่พบข้อมูล</td></tr>";
    return;
  }
  $("peerRows").innerHTML = rows.map(function(p){
    var badge = p.online ? "<span class=\"badge on\">ออนไลน์</span>" : "<span class=\"badge off\">ออฟไลน์</span>";
    return "<tr><td>" + esc(p.id) + "</td><td>" + esc(p.ip) + "</td><td>" + badge +
           "</td><td class=\"muted\">" + human(p.last_seen_seconds_ago) + "</td></tr>";
  }).join("");
}
async function loadSessions(){
  var sessions = await api("/api/sessions");
  $("statSessions").textContent = sessions.length;
  if (!sessions.length) {
    $("sessionRows").innerHTML = "<tr><td colspan=\"6\" class=\"muted\">ไม่มี session ที่กำลังเชื่อมต่อ</td></tr>";
    return;
  }
  $("sessionRows").innerHTML = sessions.map(function(s){
    return "<tr><td><code title=\"" + esc(s.uuid) + "\">" + esc(String(s.uuid).slice(0, 8)) + "</code></td>" +
      "<td>" + endpoint(s.id_a, s.client_a) + "</td>" +
      "<td>" + endpoint(s.id_b, s.client_b) + "</td>" +
      "<td class=\"muted\">" + fmtDuration(s.duration_secs) + "</td>" +
      "<td class=\"muted\">" + fmtBytes(s.bytes) + "</td>" +
      "<td><button class=\"ghost\" data-uuid=\"" + esc(s.uuid) + "\">ตัดการเชื่อมต่อ</button></td></tr>";
  }).join("");
}
async function refresh(){
  try {
    await Promise.all([loadConfig(), loadPeers()]);
    $("appErr").textContent = "";
  } catch (e) {
    $("appErr").textContent = "โหลดข้อมูลไม่สำเร็จ: " + e.message;
    if (String(e.message).indexOf("HTTP 400") >= 0 || String(e.message).indexOf("HTTP 401") >= 0) logout();
  }
  try {
    await loadSessions();
    $("sessErr").textContent = "";
  } catch (e) {
    $("sessErr").textContent = "โหลด sessions ไม่ได้ (ตรวจการตั้งค่า hbbr / ADMIN_RELAY_PORT): " + e.message;
    if (String(e.message).indexOf("HTTP 400") >= 0 || String(e.message).indexOf("HTTP 401") >= 0) logout();
  }
}
function showApp(){
  $("loginView").hidden = true;
  $("appView").hidden = false;
  refresh();
  if (timer) clearInterval(timer);
  timer = setInterval(function(){ if (!document.hidden) refresh(); }, 10000);
}
function logout(){
  key = "";
  localStorage.removeItem("rd_admin_key");
  if (timer) clearInterval(timer);
  $("appView").hidden = true;
  $("loginView").hidden = false;
  $("key").value = "";
}
async function login(){
  key = $("key").value.trim();
  $("loginErr").textContent = "";
  if (!key) { $("loginErr").textContent = "ใส่ API key ก่อน"; return; }
  try {
    await api("/api/config");
    localStorage.setItem("rd_admin_key", key);
    showApp();
  } catch (e) {
    $("loginErr").textContent = "ใช้ key ไม่ได้ (" + e.message + ")";
  }
}
$("loginBtn").addEventListener("click", login);
$("key").addEventListener("keydown", function(e){ if (e.key === "Enter") login(); });
$("refreshBtn").addEventListener("click", refresh);
$("logoutBtn").addEventListener("click", logout);
$("search").addEventListener("input", function(){ loadPeers().catch(function(){}); });
$("sessionRows").addEventListener("click", async function(e){
  var btn = e.target && e.target.closest ? e.target.closest("button[data-uuid]") : null;
  if (!btn) return;
  var uuid = btn.getAttribute("data-uuid");
  if (!confirm("ตัดการเชื่อมต่อ session นี้?")) return;
  $("sessErr").textContent = "";
  try {
    await api("/api/sessions/" + encodeURIComponent(uuid) + "/terminate", {method: "POST"});
    await loadSessions();
  } catch (err) {
    $("sessErr").textContent = "ตัดการเชื่อมต่อไม่สำเร็จ: " + err.message;
  }
});
$("relayToggle").addEventListener("change", async function(e){
  var on = e.target.checked;
  $("cfgErr").textContent = "";
  try {
    await api("/api/config/always-use-relay", {
      method: "POST",
      headers: {"Content-Type": "application/json"},
      body: JSON.stringify({enabled: on})
    });
    await loadConfig();
  } catch (err) {
    $("cfgErr").textContent = "สั่งไม่สำเร็จ: " + err.message;
    e.target.checked = !on;
  }
});
$("host").textContent = location.host;
if (key) showApp();
</script>
</body>
</html>"##;

/// Minimal single-page admin console served at `/`. It only renders the JSON
/// API: the key is entered by the operator and kept in the browser's
/// localStorage, never embedded in the page.
async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}
