#![recursion_limit = "512"]
//! Omnigraph backend for `ko-store` (skeleton, see docs/adr/0006).
use omnigraph::db::Omnigraph;
pub fn _touch() -> usize { std::mem::size_of::<Option<Omnigraph>>() }
