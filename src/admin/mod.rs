use axum::{
    extract::{Extension, Path},
    http::StatusCode,
    response::Json,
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
            .route("/api/peers", get(list_peers))
            .route("/api/peers/:id", get(get_peer))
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
