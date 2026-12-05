//! Pack configuration and identity.

use ko_kernel::{LabelSet, PackId, PackTarget, ScopeId};
use uuid::Uuid;

/// Namespace for deterministic pack ids (UUID v5).
const PACK_NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_7061_636b_0000_8000_0000_0000_0013);

#[derive(Debug, Clone, PartialEq)]
pub struct PackConfig {
    /// Claims per pack, highest belief first.
    pub max_claims: usize,
    /// Claims below this probability are left out.
    pub min_probability: f64,
    /// Clearance profiles built per tenant.
    pub max_profiles: usize,
}

impl Default for PackConfig {
    fn default() -> Self {
        Self {
            max_claims: 40,
            min_probability: 0.2,
            max_profiles: 8,
        }
    }
}

/// Identity of one pack: where, about what, for which clearance profile.
#[derive(Debug, Clone, PartialEq)]
pub struct PackKey {
    pub scope: ScopeId,
    pub target: PackTarget,
    pub profile: LabelSet,
}

pub(crate) fn target_key(target: &PackTarget) -> String {
    match target {
        PackTarget::Tenant => "tenant".to_owned(),
        PackTarget::Node(n) => format!("node:{n}"),
        PackTarget::Type(t) => format!("type:{t}"),
        PackTarget::Goal(g) => format!("goal:{g}"),
    }
}

impl PackKey {
    /// Deterministic id: UUID v5 over scope, target and profile.
    pub fn pack_id(&self) -> PackId {
        let name = format!(
            "{}|{}|{}",
            self.scope,
            target_key(&self.target),
            self.profile.key()
        );
        PackId::from_uuid(Uuid::new_v5(&PACK_NAMESPACE, name.as_bytes()))
    }

    /// Total order used to sort keys (`PackTarget` has no `Ord`).
    pub(crate) fn sort_key(&self) -> (ScopeId, String, String) {
        (self.scope, target_key(&self.target), self.profile.key())
    }
}
