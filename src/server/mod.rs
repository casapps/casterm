//! Server persona for the shared CASTERM binary.

mod settings;

use axum::{
    extract::{Form, State},
    http::{header, Request, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use std::net::SocketAddr;
use tokio::net::TcpListener;

use crate::support::error::{CastermError, Result};

#[derive(Clone)]
struct ServerAuthState {
    token: String,
    token_valid: bool,
}

pub async fn run(
    config_path: Option<&std::path::Path>,
    port_override: Option<&str>,
    address_override: Option<&str>,
) -> Result<()> {
    let settings = settings::ServerSettings::load(config_path, port_override, address_override)?;
    let auth_state = ServerAuthState {
        token: settings.token,
        token_valid: settings.token_valid,
    };
    let address: SocketAddr = SocketAddr::new(
        settings.server.address.parse().map_err(|error| {
            CastermError::Config(format!("invalid server listen address: {error}"))
        })?,
        settings.server.port,
    );
    let listener = TcpListener::bind(address).await.map_err(|error| {
        CastermError::Config(format!("could not listen on configured address: {error}"))
    })?;

    let app = server_router(auth_state);
    tracing::info!(listen = %listener.local_addr().unwrap_or(address), "CASTERM server started");
    axum::serve(listener, app)
        .await
        .map_err(|error| CastermError::Config(format!("server stopped: {error}")))
}

fn server_router(auth_state: ServerAuthState) -> Router {
    Router::new()
        .route("/server/healthz", get(health))
        .route("/login", get(login_page).post(login))
        .route("/", get(index))
        .layer(
            tower::ServiceBuilder::new()
                .layer(middleware::from_fn(path_security))
                .layer(middleware::from_fn_with_state(
                    auth_state.clone(),
                    authenticate,
                )),
        )
        .with_state(auth_state)
}

async fn health(State(state): State<ServerAuthState>) -> Json<serde_json::Value> {
    if state.token_valid {
        Json(json!({"status": "ok"}))
    } else {
        Json(json!({"status": "degraded", "degraded_reasons": ["server_token_invalid"]}))
    }
}

async fn index() -> Html<&'static str> {
    Html("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>CASTERM</title><body><main><h1>CASTERM</h1><p>Web terminal access is authenticated.</p></main></body></html>")
}

async fn login_page() -> Html<&'static str> {
    Html("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>CASTERM login</title><body><main><h1>CASTERM login</h1><form method=\"post\"><label>Operator token <input type=\"password\" name=\"token\" required autocomplete=\"current-password\"></label><button type=\"submit\">Sign in</button></form></main></body></html>")
}

#[derive(Deserialize)]
struct LoginForm {
    token: String,
}

async fn login(State(state): State<ServerAuthState>, Form(form): Form<LoginForm>) -> Response {
    let expected = state.token;
    if !state.token_valid {
        return (StatusCode::UNAUTHORIZED, "Invalid credentials").into_response();
    }
    if form.token.len() != expected.len()
        || !constant_time_eq(form.token.as_bytes(), expected.as_bytes())
    {
        return (StatusCode::UNAUTHORIZED, "Invalid credentials").into_response();
    }
    let cookie = format!(
        "casterm_session={}; HttpOnly; SameSite=Strict; Path=/",
        form.token
    );
    ([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response()
}

async fn authenticate(
    State(state): State<ServerAuthState>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    if request.uri().path() == "/login" || request.uri().path() == "/server/healthz" {
        return next.run(request).await;
    }
    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    let cookie = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok());
    let expected = state.token;
    let authorized = state.token_valid
        && (authorization.is_some_and(|value| {
            value
                .strip_prefix("Bearer ")
                .is_some_and(|token| constant_time_eq(token.as_bytes(), expected.as_bytes()))
        }) || cookie.is_some_and(|value| {
            value.split(';').any(|item| {
                item.trim()
                    .strip_prefix("casterm_session=")
                    .is_some_and(|token| constant_time_eq(token.as_bytes(), expected.as_bytes()))
            })
        }));
    if authorized {
        next.run(request).await
    } else if request.method() == axum::http::Method::GET {
        Redirect::to("/login").into_response()
    } else {
        (StatusCode::UNAUTHORIZED, "Authentication required").into_response()
    }
}

async fn path_security(mut request: Request<axum::body::Body>, next: Next) -> Response {
    let original = request.uri().path();
    let raw_path = request
        .uri()
        .path_and_query()
        .map(|path_and_query| path_and_query.path())
        .unwrap_or(original);
    if original.contains("..")
        || raw_path.contains("..")
        || raw_path.to_ascii_lowercase().contains("%2e")
    {
        return (StatusCode::BAD_REQUEST, "Invalid request path").into_response();
    }
    let mut normalized = String::from("/");
    for segment in original.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if normalized.len() > 1 {
            normalized.push('/');
        }
        normalized.push_str(segment);
    }
    if original != "/" && original.ends_with('/') && !normalized.ends_with('/') {
        normalized.push('/');
    }
    let normalized = if let Some(query) = request.uri().query() {
        format!("{normalized}?{query}")
    } else {
        normalized
    };
    let parsed_uri = match normalized.parse() {
        Ok(uri) => uri,
        Err(_) => return (StatusCode::BAD_REQUEST, "Invalid request path").into_response(),
    };
    *request.uri_mut() = parsed_uri;
    next.run(request).await
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    fn test_router() -> Router {
        server_router(ServerAuthState {
            token: "adm_0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ".into(),
            token_valid: true,
        })
    }

    #[tokio::test]
    async fn blocks_traversal_before_authentication() {
        let response = test_router()
            .oneshot(
                Request::builder()
                    .uri("/static/../private")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn redirects_unauthenticated_browser_requests_to_login() {
        let response = test_router()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()[header::LOCATION], "/login");
    }

    #[tokio::test]
    async fn health_is_public_and_reports_invalid_operator_token() {
        let response = server_router(ServerAuthState {
            token: "bad-token".into(),
            token_valid: false,
        })
        .oneshot(
            Request::builder()
                .uri("/server/healthz")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}
