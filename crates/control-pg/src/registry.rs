//! `PgRegistry`: the tenant registry in Postgres. Same rules and errors as `MemoryRegistry`;
//! unique constraints back the slug and domain rules so they hold under concurrency.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_control::{
    ControlError, Tenant, TenantModelSettings, TenantRegistry, TenantStatus, validate_tenant_name,
};
use ko_kernel::{Region, TenantId};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::PgError;

/// Postgres-backed tenant registry. Cheap to clone (it shares the pool).
///
/// Differences from `MemoryRegistry`, all consequences of the storage: `created_at` keeps
/// microsecond precision, and a domain repeated within one tenant's own list is stored once.
#[derive(Debug, Clone)]
pub struct PgRegistry {
    pool: PgPool,
}

/// `SELECT` of a whole tenant with its domains (in the order they were given), plus a tail.
macro_rules! tenant_select {
    ($tail:literal) => {
        concat!(
            "SELECT t.id, t.slug, t.name, t.region, t.regulated, t.status, t.created_at, \
             COALESCE((SELECT array_agg(d.domain ORDER BY d.ord) FROM tenant_domains d \
                       WHERE d.tenant_id = t.id), '{}') AS domains \
             FROM tenants t ",
            $tail
        )
    };
}

fn status_name(s: TenantStatus) -> &'static str {
    match s {
        TenantStatus::Provisioning => "provisioning",
        TenantStatus::Active => "active",
        TenantStatus::Suspended => "suspended",
        TenantStatus::Deleted => "deleted",
    }
}

fn parse_status(s: &str) -> Result<TenantStatus, PgError> {
    Ok(match s {
        "provisioning" => TenantStatus::Provisioning,
        "active" => TenantStatus::Active,
        "suspended" => TenantStatus::Suspended,
        "deleted" => TenantStatus::Deleted,
        other => return Err(PgError::Corrupt(format!("unknown tenant status {other:?}"))),
    })
}

fn row_tenant(row: &PgRow) -> Result<Tenant, PgError> {
    let region: String = row.try_get("region")?;
    let status: String = row.try_get("status")?;
    Ok(Tenant {
        id: TenantId::from_uuid(row.try_get("id")?),
        slug: row.try_get("slug")?,
        name: row.try_get("name")?,
        region: Region::new(region),
        domains: row.try_get("domains")?,
        regulated: row.try_get("regulated")?,
        status: parse_status(&status)?,
        created_at: row.try_get::<DateTime<Utc>, _>("created_at")?,
    })
}

/// `^[a-z0-9][a-z0-9-]{1,62}$`. Same rule as `ko_control`'s (private) check; the database
/// also enforces it with a CHECK constraint.
fn valid_slug(slug: &str) -> bool {
    if !(2..=63).contains(&slug.len()) {
        return false;
    }
    slug.bytes().enumerate().all(|(i, c)| {
        let alnum = c.is_ascii_lowercase() || c.is_ascii_digit();
        if i == 0 { alnum } else { alnum || c == b'-' }
    })
}

/// The lowercase domain of an address (text after the last `@`), if the address is well formed.
fn email_domain(email: &str) -> Option<String> {
    match email.rsplit_once('@') {
        Some((local, domain)) if !local.is_empty() && !domain.is_empty() => {
            Some(domain.to_lowercase())
        }
        _ => None,
    }
}

fn db(e: sqlx::Error) -> ControlError {
    PgError::Db(e).into()
}

fn constraint_of(e: &sqlx::Error) -> Option<&str> {
    e.as_database_error()
        .filter(|d| d.is_unique_violation())
        .and_then(|d| d.constraint())
}

impl PgRegistry {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn one(
        &self,
        query: sqlx::query::Query<'_, sqlx::Postgres, sqlx::postgres::PgArguments>,
    ) -> Result<Option<Tenant>, ControlError> {
        let row = query.fetch_optional(&self.pool).await.map_err(db)?;
        row.as_ref().map(row_tenant).transpose().map_err(Into::into)
    }
}

#[async_trait]
impl TenantRegistry for PgRegistry {
    async fn create(&self, tenant: Tenant) -> Result<(), ControlError> {
        if !valid_slug(&tenant.slug) {
            return Err(ControlError::BadSlug(tenant.slug));
        }
        let mut domains: Vec<String> = Vec::new();
        for d in tenant.domains.iter().map(|d| d.to_lowercase()) {
            if !domains.contains(&d) {
                domains.push(d);
            }
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let inserted = sqlx::query(
            "INSERT INTO tenants (id, slug, name, region, regulated, status, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(tenant.id.as_uuid())
        .bind(&tenant.slug)
        .bind(&tenant.name)
        .bind(tenant.region.as_str())
        .bind(tenant.regulated)
        .bind(status_name(tenant.status))
        .bind(tenant.created_at)
        .execute(&mut *tx)
        .await;
        if let Err(e) = inserted {
            return Err(match constraint_of(&e) {
                Some("tenants_slug_unique") => ControlError::SlugTaken(tenant.slug),
                Some("tenants_pkey") => {
                    ControlError::Backend(format!("tenant id already exists: {}", tenant.id))
                }
                _ => db(e),
            });
        }
        for (ord, domain) in domains.iter().enumerate() {
            let inserted = sqlx::query(
                "INSERT INTO tenant_domains (domain, tenant_id, ord) VALUES ($1, $2, $3)",
            )
            .bind(domain)
            .bind(tenant.id.as_uuid())
            .bind(i32::try_from(ord).unwrap_or(i32::MAX))
            .execute(&mut *tx)
            .await;
            if let Err(e) = inserted {
                return Err(match constraint_of(&e) {
                    Some("tenant_domains_domain_unique") => {
                        ControlError::DomainTaken(domain.clone())
                    }
                    _ => db(e),
                });
            }
        }
        tx.commit().await.map_err(db)
    }

    async fn get(&self, id: TenantId) -> Result<Option<Tenant>, ControlError> {
        self.one(sqlx::query(tenant_select!("WHERE t.id = $1")).bind(id.as_uuid()))
            .await
    }

    async fn by_slug(&self, slug: &str) -> Result<Option<Tenant>, ControlError> {
        self.one(sqlx::query(tenant_select!("WHERE t.slug = $1")).bind(slug))
            .await
    }

    async fn by_email(&self, email: &str) -> Result<Option<Tenant>, ControlError> {
        let Some(domain) = email_domain(email) else {
            return Ok(None);
        };
        self.one(
            sqlx::query(tenant_select!(
                "WHERE t.status = 'active' AND EXISTS \
                 (SELECT 1 FROM tenant_domains d WHERE d.tenant_id = t.id AND d.domain = $1)"
            ))
            .bind(domain),
        )
        .await
    }

    async fn set_status(&self, id: TenantId, status: TenantStatus) -> Result<(), ControlError> {
        let done = sqlx::query("UPDATE tenants SET status = $2 WHERE id = $1")
            .bind(id.as_uuid())
            .bind(status_name(status))
            .execute(&self.pool)
            .await
            .map_err(db)?;
        if done.rows_affected() == 0 {
            return Err(ControlError::NotFound);
        }
        Ok(())
    }

    async fn set_name(&self, id: TenantId, name: &str) -> Result<Tenant, ControlError> {
        let name = validate_tenant_name(name)?;
        let done = sqlx::query("UPDATE tenants SET name = $2 WHERE id = $1")
            .bind(id.as_uuid())
            .bind(&name)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        if done.rows_affected() == 0 {
            return Err(ControlError::NotFound);
        }
        self.get(id).await?.ok_or(ControlError::NotFound)
    }

    async fn list(&self) -> Result<Vec<Tenant>, ControlError> {
        let rows = sqlx::query(tenant_select!("ORDER BY t.slug COLLATE \"C\""))
            .fetch_all(&self.pool)
            .await
            .map_err(db)?;
        rows.iter()
            .map(|r| row_tenant(r).map_err(Into::into))
            .collect()
    }

    async fn model_settings(
        &self,
        id: TenantId,
    ) -> Result<Option<TenantModelSettings>, ControlError> {
        let row = sqlx::query("SELECT settings FROM tenant_model_settings WHERE tenant_id = $1")
            .bind(id.as_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
        let Some(row) = row else { return Ok(None) };
        let value: serde_json::Value = row.try_get("settings").map_err(db)?;
        let settings =
            serde_json::from_value(value).map_err(|e| ControlError::from(PgError::Json(e)))?;
        Ok(Some(settings))
    }

    async fn set_model_settings(
        &self,
        id: TenantId,
        settings: Option<TenantModelSettings>,
    ) -> Result<(), ControlError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        // Lock the tenant row so a concurrent change sees a consistent tenant.
        let exists = sqlx::query("SELECT 1 FROM tenants WHERE id = $1 FOR SHARE")
            .bind(id.as_uuid())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
        if exists.is_none() {
            return Err(ControlError::NotFound);
        }
        match settings {
            Some(s) => {
                let value =
                    serde_json::to_value(&s).map_err(|e| ControlError::from(PgError::Json(e)))?;
                sqlx::query(
                    "INSERT INTO tenant_model_settings (tenant_id, settings) VALUES ($1, $2)
                     ON CONFLICT (tenant_id) DO UPDATE SET settings = EXCLUDED.settings",
                )
                .bind(id.as_uuid())
                .bind(value)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
            None => {
                sqlx::query("DELETE FROM tenant_model_settings WHERE tenant_id = $1")
                    .bind(id.as_uuid())
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
            }
        }
        tx.commit().await.map_err(db)
    }
}
