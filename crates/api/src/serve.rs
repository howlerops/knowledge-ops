//! Reusable serving and dev bootstrap, shared by `ko-server` and other host binaries
//! (for example the Omnigraph-backed server in `backends/omnigraph`).

use std::net::SocketAddr;

use chrono::{DateTime, Utc};
use ko_graph::ROLE_ADMIN;
use ko_kernel::{Person, PersonId, Region};
use ko_store::Ref;
use ko_worker::{NewTenant, Runtime, RuntimeError};

use crate::auth::{DevTokens, Identity};
use crate::error::ApiError;
use crate::{ApiState, router};

/// Serves `router(state)` on `addr` until ctrl-c; logs the bound address only.
pub async fn serve(state: ApiState, addr: SocketAddr) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    tracing::info!(addr = %bound, "listening");
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutting down");
        })
        .await
}

/// The dev tenant, its admin and the admin's bearer token. `Debug` hides the token.
#[derive(Clone)]
pub struct DevBootstrap {
    pub tenant_slug: String,
    pub admin_email: String,
    pub token: String,
}

impl std::fmt::Debug for DevBootstrap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevBootstrap")
            .field("tenant_slug", &self.tenant_slug)
            .field("admin_email", &self.admin_email)
            .field("token", &"..")
            .finish()
    }
}

fn bad(message: &str) -> ApiError {
    ApiError::bad_request(message.to_owned())
}

/// Ensures the dev tenant and admin exist and returns the authenticator for the token.
///
/// Idempotent: if the tenant slug already exists (a restart), it is reused, not
/// re-provisioned, and the admin person is found by email (added with the admin role if the
/// tenant has no such person). A tenant that exists but is not `Active` is an error.
pub async fn dev_bootstrap(
    runtime: &Runtime,
    cfg: &DevBootstrap,
    now: DateTime<Utc>,
) -> Result<DevTokens, ApiError> {
    let (local, domain) = cfg
        .admin_email
        .rsplit_once('@')
        .filter(|(l, d)| !l.is_empty() && !d.is_empty())
        .ok_or_else(|| bad("admin email is not an email address"))?;

    let identity = match runtime
        .registry()
        .by_slug(&cfg.tenant_slug)
        .await
        .map_err(RuntimeError::from)?
    {
        None => {
            let admin = new_admin(local, &cfg.admin_email);
            let admin_id = admin.id;
            let tenant = runtime
                .provision(
                    NewTenant {
                        slug: cfg.tenant_slug.clone(),
                        name: cfg.tenant_slug.clone(),
                        region: Region::new("dev"),
                        domains: vec![domain.to_owned()],
                        regulated: false,
                        admin,
                    },
                    now,
                )
                .await?;
            Identity {
                tenant: tenant.id,
                person: admin_id,
            }
        }
        Some(tenant) => {
            let rt = runtime.tenant(tenant.id).await?;
            let ctx = rt.system_ctx();
            let view = rt.graph.view(&ctx, &Ref::main()).await?;
            let found = view
                .records::<Person>()
                .await?
                .into_iter()
                .find(|r| {
                    r.value
                        .email
                        .as_deref()
                        .is_some_and(|e| e.eq_ignore_ascii_case(&cfg.admin_email))
                })
                .map(|r| r.value.id);
            let person = match found {
                Some(id) => id,
                None => {
                    let admin = new_admin(local, &cfg.admin_email);
                    let id = admin.id;
                    rt.graph.add_person(&ctx, admin, &[ROLE_ADMIN], &[]).await?;
                    id
                }
            };
            Identity {
                tenant: tenant.id,
                person,
            }
        }
    };

    let tokens = DevTokens::new();
    tokens.insert(&cfg.token, identity);
    Ok(tokens)
}

fn new_admin(local: &str, email: &str) -> Person {
    Person {
        id: PersonId::new(),
        display_name: local.to_owned(),
        email: Some(email.to_owned()),
        manager: None,
        locale: None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeSet;
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use http_body_util::BodyExt;
    use ko_control::{MemoryMeter, MemoryRegistry, TenantRegistry};
    use ko_models::{MockChat, ModelSet};
    use ko_policy::PolicySet;
    use ko_skills::ActionRegistry;
    use ko_store::MemoryStore;
    use ko_worker::{FixedModels, MemoryQueue, NoConnectors, RuntimeParts};
    use tower::ServiceExt;

    use super::*;

    /// A runtime over the given shared store and registry: dropping it and building another
    /// over the same two is a restart.
    fn runtime(store: &Arc<MemoryStore>, registry: &Arc<MemoryRegistry>) -> Runtime {
        Runtime::new(RuntimeParts {
            store: store.clone(),
            registry: registry.clone(),
            meter: Arc::new(MemoryMeter::new()),
            models: Arc::new(FixedModels(ModelSet::offline(Arc::new(MockChat::new())))),
            queue: Arc::new(MemoryQueue::new()),
            policies: PolicySet::default_policies(),
            connectors: Arc::new(NoConnectors),
            actions: ActionRegistry::new(),
            allowed_actions: BTreeSet::new(),
        })
    }

    async fn me(
        runtime: Runtime,
        tokens: DevTokens,
        token: &str,
    ) -> (StatusCode, serde_json::Value) {
        let app = router(ApiState {
            runtime,
            auth: Arc::new(tokens),
            worker_inline: true,
        });
        let response = app
            .oneshot(
                Request::get("/v1/me")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn dev_bootstrap_is_idempotent() {
        let store = Arc::new(MemoryStore::new());
        let registry = Arc::new(MemoryRegistry::new());
        let cfg = DevBootstrap {
            tenant_slug: "dev".into(),
            admin_email: "Admin@dev.example".into(),
            token: "tok-1".into(),
        };
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();

        let rt1 = runtime(&store, &registry);
        let t1 = dev_bootstrap(&rt1, &cfg, now).await.unwrap();
        let (status, first) = me(rt1, t1, "tok-1").await;
        assert_eq!(status, StatusCode::OK);

        // Same registry and store, new runtime: a restart. The second call reuses both.
        let rt2 = runtime(&store, &registry);
        let t2 = dev_bootstrap(&rt2, &cfg, now).await.unwrap();
        let (status, second) = me(rt2.clone(), t2, "tok-1").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first["person"], second["person"]);
        assert_eq!(second["roles"], first["roles"]);
        assert_eq!(registry.list().await.unwrap().len(), 1);

        // A third call on the same runtime, and a wrong token still fails.
        let t3 = dev_bootstrap(&rt2, &cfg, now).await.unwrap();
        let (status, third) = me(rt2.clone(), t3.clone(), "tok-1").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first["person"], third["person"]);
        assert_eq!(me(rt2, t3, "other").await.0, StatusCode::UNAUTHORIZED);
    }
}
