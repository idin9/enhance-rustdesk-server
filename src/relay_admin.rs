use axum::{
    extract::{Extension, Path},
    http::StatusCode,
    response::Json,
    routing::{get, post},
    Router, TypedHeader,
};
use axum::headers::{authorization::Bearer, Authorization};
use hbb_common::log;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use crate::relay_server::{list_sessions, terminate_session, RelaySessionView};

/// hbbr's session API is an internal boundary consumed by hbbs's admin proxy and
/// defaults to loopback so relay control is not exposed on the public network.
const DEFAULT_RELAY_ADMIN_BIND: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

#[derive(Clone)]
struct RelayAdminState {
    api_key: String,
}

pub(crate) async fn start(port: u16, api_key: String) -> std::io::Result<()> {
    let bind = {
        let raw = crate::common::get_arg("ADMIN_RELAY_BIND");
        if raw.trim().is_empty() {
            DEFAULT_RELAY_ADMIN_BIND
        } else {
            raw.trim().parse::<IpAddr>().map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("invalid ADMIN_RELAY_BIND: {e}"),
                )
            })?
        }
    };
    let addr = SocketAddr::new(bind, port);
    let state = RelayAdminState { api_key };
    let app = Router::new()
        .route("/api/sessions", get(list))
        .route("/api/sessions/:uuid/terminate", post(terminate))
        .layer(Extension(state))
        .into_make_service();
    log::info!("Relay admin API listening on {addr}");
    axum::Server::bind(&addr)
        .serve(app)
        .await
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
    Ok(())
}

fn check_auth(token: &str, api_key: &str) -> Result<(), StatusCode> {
    if token == api_key {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn list(
    TypedHeader(Authorization(bearer)): TypedHeader<Authorization<Bearer>>,
    Extension(state): Extension<RelayAdminState>,
) -> Result<Json<Vec<RelaySessionView>>, StatusCode> {
    check_auth(bearer.token(), &state.api_key)?;
    Ok(Json(list_sessions().await))
}

#[derive(serde::Serialize)]
struct TerminateView {
    terminated: bool,
    uuid: String,
}

async fn terminate(
    TypedHeader(Authorization(bearer)): TypedHeader<Authorization<Bearer>>,
    Extension(state): Extension<RelayAdminState>,
    Path(uuid): Path<String>,
) -> Result<Json<TerminateView>, StatusCode> {
    check_auth(bearer.token(), &state.api_key)?;
    if uuid.is_empty()
        || uuid.len() > 128
        || !uuid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    if terminate_session(&uuid).await {
        Ok(Json(TerminateView {
            terminated: true,
            uuid,
        }))
    } else {
        Err(StatusCode::NOT_FOUND)
    }
}
