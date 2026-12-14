//! Authentication: every request carries a projected service-account token for this service's
//! audience (`agent-dispatcher` for the dispatcher, `agent-loop` for the agent loop). The service
//! asks the API server who it belongs to (TokenReview), then authorizes by service account:
//! - dispatcher sandbox API: the `sandbox` service account, and the token must be bound to a pod;
//! - dispatcher control API: the configured clients (the agent loop);
//! - agent loop: people's service accounts and scheduled runs (ADR-0024).
//!
//! **Delegation:** a client listed as delegating (the agent loop) may name, in the
//! `x-on-behalf-of` header, the person it acts for. The dispatcher then gives that person
//! ownership of sessions and workspaces. Any other caller sending the header is refused.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use k8s_openapi::api::authentication::v1::{TokenReview, TokenReviewSpec};
use kube::api::PostParams;

/// Who called, as established by TokenReview.
#[derive(Debug, Clone, PartialEq)]
pub struct Caller {
    /// e.g. `system:serviceaccount:agent-sandboxes:sandbox`
    pub username: String,
    /// Set when the token is bound to a pod (projected tokens are).
    pub pod_name: Option<String>,
    /// UID of that pod. A pod recreated under the same name has a new UID.
    pub pod_uid: Option<String>,
    /// The person a delegating client acts for (`x-on-behalf-of`), once accepted.
    pub on_behalf: Option<String>,
}

/// Header in which a delegating client names the person it acts for.
pub const ON_BEHALF_HEADER: &str = "x-on-behalf-of";

/// Whether `user` matches an allow-list entry: exact, or `system:serviceaccount:<ns>:*` for every
/// service account of a namespace.
pub fn matches(entry: &str, user: &str) -> bool {
    match entry.strip_suffix('*') {
        Some(prefix) if prefix.ends_with(':') => {
            user.starts_with(prefix) && user.len() > prefix.len()
        }
        _ => entry == user,
    }
}

const POD_NAME_EXTRA: &str = "authentication.kubernetes.io/pod-name";
const POD_UID_EXTRA: &str = "authentication.kubernetes.io/pod-uid";

#[derive(Clone)]
pub enum Authenticator {
    /// TokenReview against the API server, for tokens issued to `audience`.
    Kube {
        client: kube::Client,
        audience: String,
    },
    /// Fixed token -> caller table, for tests.
    Static(Arc<HashMap<String, Caller>>),
}

impl Authenticator {
    /// Returns the caller, or `None` when the token is not valid for the dispatcher's audience.
    pub async fn review(&self, token: &str) -> Result<Option<Caller>> {
        match self {
            Authenticator::Static(table) => Ok(table.get(token).cloned()),
            Authenticator::Kube { client, audience } => {
                let review = TokenReview {
                    spec: TokenReviewSpec {
                        token: token.to_string(),
                        audiences: Some(vec![audience.clone()]),
                    },
                    ..Default::default()
                };
                let api: kube::Api<TokenReview> = kube::Api::all(client.clone());
                let reviewed = api
                    .create(&PostParams::default(), &review)
                    .await
                    .context("TokenReview")?;
                let Some(status) = reviewed.status else {
                    return Ok(None);
                };
                let audience_ok = status
                    .audiences
                    .as_ref()
                    .is_some_and(|a| a.iter().any(|a| a == audience));
                if status.authenticated != Some(true) || !audience_ok {
                    return Ok(None);
                }
                let Some(user) = status.user else {
                    return Ok(None);
                };
                let extra = |key: &str| {
                    user.extra
                        .as_ref()
                        .and_then(|e| e.get(key))
                        .and_then(|v| v.first().cloned())
                };
                let (pod_name, pod_uid) = (extra(POD_NAME_EXTRA), extra(POD_UID_EXTRA));
                Ok(user.username.map(|username| Caller {
                    username,
                    pod_name,
                    pod_uid,
                    on_behalf: None,
                }))
            }
        }
    }
}

/// Which callers an API accepts.
#[derive(Clone)]
pub struct Policy {
    pub authenticator: Authenticator,
    /// Exact user names, or `system:serviceaccount:<ns>:*`.
    pub allowed_users: Arc<Vec<String>>,
    pub require_pod: bool,
    /// Callers that may act for someone else with `x-on-behalf-of`.
    pub delegating_users: Arc<Vec<String>>,
}

impl Policy {
    pub fn allows(&self, user: &str) -> bool {
        self.allowed_users.iter().any(|e| matches(e, user))
    }
}

/// Axum middleware: authenticate the bearer token, authorize the caller, and put the [`Caller`]
/// into the request extensions. 401 for a missing or invalid token, 403 for a valid token of the
/// wrong identity.
pub async fn require(State(policy): State<Policy>, mut req: Request, next: Next) -> Response {
    let token = req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    let Some(token) = token.filter(|t| !t.is_empty()) else {
        return (StatusCode::UNAUTHORIZED, "missing bearer token\n").into_response();
    };
    let mut caller = match policy.authenticator.review(token).await {
        Ok(Some(caller)) => caller,
        Ok(None) => return (StatusCode::UNAUTHORIZED, "invalid token\n").into_response(),
        Err(e) => {
            tracing::error!("token review failed: {e:#}");
            return (StatusCode::SERVICE_UNAVAILABLE, "token review failed\n").into_response();
        }
    };
    if !policy.allows(&caller.username) || (policy.require_pod && caller.pod_name.is_none()) {
        tracing::warn!(user = caller.username, pod = ?caller.pod_name, path = %req.uri().path(), "forbidden");
        return (StatusCode::FORBIDDEN, "forbidden\n").into_response();
    }
    if let Some(value) = req.headers().get(ON_BEHALF_HEADER) {
        let delegating = policy.delegating_users.contains(&caller.username);
        let person =
            value.to_str().ok().map(str::trim).filter(|p| {
                !p.is_empty() && p.len() <= 253 && p.chars().all(|c| c.is_ascii_graphic())
            });
        match (delegating, person) {
            (true, Some(person)) => caller.on_behalf = Some(person.to_string()),
            _ => {
                tracing::warn!(user = caller.username, "refused x-on-behalf-of");
                return (
                    StatusCode::FORBIDDEN,
                    "forbidden: may not act for someone else\n",
                )
                    .into_response();
            }
        }
    }
    req.extensions_mut().insert(caller);
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn allow_list_entries() {
        let ns = "system:serviceaccount:agent-users:*";
        assert!(matches(ns, "system:serviceaccount:agent-users:owner"));
        assert!(!matches(ns, "system:serviceaccount:agent-users:"));
        assert!(!matches(ns, "system:serviceaccount:agent-users-x:owner"));
        assert!(!matches(
            ns,
            "system:serviceaccount:agent-control:agent-loop"
        ));
        let exact = "system:serviceaccount:agent-control:agent-loop";
        assert!(matches(exact, exact));
        assert!(!matches(
            exact,
            "system:serviceaccount:agent-control:agent-loop2"
        ));
        // A lone "*" is not a wildcard for everyone.
        assert!(!matches("*", "system:serviceaccount:a:b"));
    }
}
