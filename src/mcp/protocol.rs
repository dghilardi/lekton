//! Protocol versions of the MCP endpoint.

use axum::{
    extract::Request,
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};

/// The newest protocol version that `rmcp` 1.x implements on the server.
const NEWEST_VERSION: &str = "2025-11-25";

/// Tell a client of a newer protocol that this server needs `initialize`.
///
/// Since 2026-07-28 there is no handshake: a client may send any request
/// first, and goes back to `initialize` on a 400 with a body it does not
/// recognize. `rmcp` 1.x answers 422 instead or, without sessions, a result
/// that lacks what the new version requires.
pub async fn refuse_newer_protocol(request: Request, next: Next) -> Response {
    let headers = request.headers();
    let newer = headers
        .get("mcp-protocol-version")
        .and_then(|version| version.to_str().ok())
        .is_some_and(|version| version > NEWEST_VERSION);
    // A session proves the handshake took place, whatever version it named.
    if newer && !headers.contains_key("mcp-session-id") {
        return (
            StatusCode::BAD_REQUEST,
            format!("Unsupported MCP-Protocol-Version: the newest supported is {NEWEST_VERSION}"),
        )
            .into_response();
    }
    next.run(request).await
}
