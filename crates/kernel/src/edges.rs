//! Kernel edge type names.

pub const ASSERTED_BY: &str = "asserted_by";
pub const DERIVED_FROM: &str = "derived_from";
pub const ABOUT: &str = "about";
pub const SUPPORTS: &str = "supports";
pub const CONTRADICTS: &str = "contradicts";
pub const SUPERSEDES: &str = "supersedes";
pub const SPAWNED_BY: &str = "spawned_by";
pub const SERVES_GOAL: &str = "serves_goal";
pub const OWNED_BY: &str = "owned_by";
pub const IN_SCOPE: &str = "in_scope";
pub const MEMBER_OF: &str = "member_of";
pub const HAS_ROLE: &str = "has_role";
pub const REPORTS_TO: &str = "reports_to";

/// All kernel edge type names.
pub const KERNEL_EDGES: &[&str] = &[
    ASSERTED_BY,
    DERIVED_FROM,
    ABOUT,
    SUPPORTS,
    CONTRADICTS,
    SUPERSEDES,
    SPAWNED_BY,
    SERVES_GOAL,
    OWNED_BY,
    IN_SCOPE,
    MEMBER_OF,
    HAS_ROLE,
    REPORTS_TO,
];
