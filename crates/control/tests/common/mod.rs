#![allow(clippy::unwrap_used)]
#![allow(dead_code)]

use chrono::{TimeZone, Utc};
use ko_control::{Tenant, TenantStatus};
use ko_kernel::{Region, TenantId};

pub fn tenant(slug: &str, domains: &[&str], regulated: bool, status: TenantStatus) -> Tenant {
    Tenant {
        id: TenantId::new(),
        slug: slug.to_string(),
        name: format!("Tenant {slug}"),
        region: Region::new("us-east"),
        domains: domains.iter().map(|d| d.to_string()).collect(),
        regulated,
        status,
        created_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
    }
}
