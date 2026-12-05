use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use ko_kernel::{NodeId, TenantId};
use ko_models::cosine;

use crate::{EmbeddingIndex, IndexError};

/// Exact (brute-force) cosine index in memory. Every tenant has its own table: a query
/// can only ever see vectors upserted under the same tenant id.
#[derive(Default)]
pub struct MemoryIndex {
    tenants: Mutex<BTreeMap<TenantId, BTreeMap<NodeId, Vec<f32>>>>,
}

impl MemoryIndex {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<TenantId, BTreeMap<NodeId, Vec<f32>>>> {
        self.tenants.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl EmbeddingIndex for MemoryIndex {
    async fn upsert(
        &self,
        tenant: TenantId,
        items: Vec<(NodeId, Vec<f32>)>,
    ) -> Result<(), IndexError> {
        let mut all = self.lock();
        let table = all.entry(tenant).or_default();
        for (id, v) in items {
            table.insert(id, v);
        }
        Ok(())
    }

    async fn remove(&self, tenant: TenantId, ids: &[NodeId]) -> Result<(), IndexError> {
        let mut all = self.lock();
        if let Some(table) = all.get_mut(&tenant) {
            for id in ids {
                table.remove(id);
            }
        }
        Ok(())
    }

    async fn nearest(
        &self,
        tenant: TenantId,
        query: &[f32],
        limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, IndexError> {
        let all = self.lock();
        let Some(table) = all.get(&tenant) else {
            return Ok(Vec::new());
        };
        let mut hits: Vec<(NodeId, f32)> = table
            .iter()
            .map(|(id, v)| (*id, cosine(query, v)))
            .collect();
        // The table is in id order and the sort is stable: ties stay by id.
        hits.sort_by(|a, b| b.1.total_cmp(&a.1));
        hits.truncate(limit);
        Ok(hits)
    }

    async fn len(&self, tenant: TenantId) -> Result<usize, IndexError> {
        Ok(self.lock().get(&tenant).map_or(0, BTreeMap::len))
    }
}
