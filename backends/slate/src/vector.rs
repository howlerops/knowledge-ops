//! The semantic index on slate-orm (what replaces `ko_index::MemoryIndex`): one table of vectors,
//! tenant-scoped like every other table, and EXACT k-nearest-neighbour by cosine distance. slate-orm
//! has no approximate index: a query reads every vector the tenant restriction admits.
//!
//! Same method shapes as `ko_index::EmbeddingIndex` (this crate does not depend on `ko-index`,
//! which sits above `ko-store` in the layering), so it is a drop-in for a thin adapter.

use ko_kernel::{NodeId, TenantId};
use ko_store::StoreError;
use slate_kernel::{Expr, KvReadStore, KvStore, Metric, Query, RecordStore, Scalar, SortKey};
use slate_schema::{Ordinal, Row};
use slate_tuple::Value;

use crate::error::SlateError;
use crate::read::{E, R};
use crate::schema::{Tables, build_tables, catalog, context_for, security};

pub struct SlateVectorIndex<S> {
    rs: RecordStore<S>,
    tables: Tables,
}

impl<S: KvStore + KvReadStore> SlateVectorIndex<S> {
    pub fn new(kv: S) -> Result<Self, SlateError> {
        let tables = build_tables()?;
        let rs = RecordStore::new(kv, catalog(&tables)?, security());
        Ok(Self { rs, tables })
    }

    pub async fn upsert(
        &self,
        tenant: TenantId,
        items: Vec<(NodeId, Vec<f32>)>,
    ) -> Result<(), StoreError> {
        let t = tenant.as_uuid();
        let sec = context_for(t);
        let rows: Vec<Row> = items
            .into_iter()
            .map(|(n, v)| {
                Row::new(vec![
                    Value::Uuid(t),
                    Value::Uuid(n.as_uuid()),
                    Value::Vector(v),
                ])
            })
            .collect();
        let mut attempt = 0;
        loop {
            attempt += 1;
            let txn = self
                .rs
                .begin()
                .await
                .map_err(|k| StoreError::from(E::from(k)))?;
            let r: R<()> =
                async { Ok(txn.upsert_many(&sec, &self.tables.vec, &rows).await?) }.await;
            match r {
                Ok(()) => match txn.commit().await {
                    Ok(_) => return Ok(()),
                    Err(k) if k.is_retryable() && attempt < 20 => continue,
                    Err(k) => return Err(StoreError::from(E::from(k))),
                },
                Err(E::Kernel(k)) if k.is_retryable() && attempt < 20 => {
                    txn.rollback();
                }
                Err(e) => {
                    txn.rollback();
                    return Err(StoreError::from(e));
                }
            }
        }
    }

    pub async fn remove(&self, tenant: TenantId, ids: &[NodeId]) -> Result<(), StoreError> {
        let t = tenant.as_uuid();
        let sec = context_for(t);
        let txn = self
            .rs
            .begin()
            .await
            .map_err(|k| StoreError::from(E::from(k)))?;
        for id in ids {
            let r = txn
                .delete(
                    &sec,
                    &self.tables.vec,
                    &[Value::Uuid(t), Value::Uuid(id.as_uuid())],
                )
                .await;
            if let Err(k) = r {
                txn.rollback();
                return Err(StoreError::from(E::from(k)));
            }
        }
        txn.commit()
            .await
            .map_err(|k| StoreError::from(E::from(k)))?;
        Ok(())
    }

    /// Up to `limit` nearest nodes by cosine similarity, best first, ties by id.
    pub async fn nearest(
        &self,
        tenant: TenantId,
        query: &[f32],
        limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, StoreError> {
        let t = tenant.as_uuid();
        let sec = context_for(t);
        let snap = self
            .rs
            .snapshot()
            .await
            .map_err(|k| StoreError::from(E::from(k)))?;
        let dist = Query::computed(&self.tables.vec, 0);
        let q = Query::all()
            .filter(Expr::True)
            .computing([Scalar::column(Ordinal(2)).distance(query.to_vec(), Metric::Cosine)])
            .sort_by([SortKey::asc(dist), SortKey::asc(Ordinal(1))])
            .limit(limit);
        let rows = snap
            .execute(&sec, &self.tables.vec, &q)
            .await
            .map_err(|k| StoreError::from(E::from(k)))?
            .collect()
            .await
            .map_err(|k| StoreError::from(E::from(k)))?;
        let mut out = Vec::new();
        for r in rows {
            let id = match r.values().get(1) {
                Some(Value::Uuid(u)) => NodeId::from_uuid(*u),
                other => return Err(StoreError::Backend(format!("node column: {other:?}"))),
            };
            let d = match r.values().get(3) {
                Some(Value::F64(d)) => *d,
                other => return Err(StoreError::Backend(format!("distance column: {other:?}"))),
            };
            out.push((id, (1.0 - d) as f32));
        }
        Ok(out)
    }

    pub async fn len(&self, tenant: TenantId) -> Result<usize, StoreError> {
        let t = tenant.as_uuid();
        let sec = context_for(t);
        let snap = self
            .rs
            .snapshot()
            .await
            .map_err(|k| StoreError::from(E::from(k)))?;
        let n = snap
            .count(&sec, &self.tables.vec, &Query::all())
            .await
            .map_err(|k| StoreError::from(E::from(k)))?;
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    }
}
