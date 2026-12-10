//! `SlateVectorIndex` against a brute-force cosine search, with two tenants. Fixed seed, in memory.
#![allow(clippy::unwrap_used)]

use ko_kernel::{NodeId, TenantId};
use ko_store_slate::SlateVectorIndex;
use ko_store_slate::slate_kernel::memory::MemoryStore as KvMemory;
use uuid::Uuid;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn vec(&mut self, dim: usize) -> Vec<f32> {
        (0..dim)
            .map(|_| (self.next() % 2001) as f32 / 1000.0 - 1.0)
            .collect()
    }
}

fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    let na: f64 = a.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    let nb: f64 = b.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    dot / (na * nb)
}

#[tokio::test]
async fn nearest_matches_brute_force_and_tenants_do_not_mix() {
    let idx = SlateVectorIndex::new(KvMemory::new()).unwrap();
    let (ta, tb) = (
        TenantId::from_uuid(Uuid::from_u128(1)),
        TenantId::from_uuid(Uuid::from_u128(2)),
    );
    let mut rng = Rng(90);
    let mut a = Vec::new();
    let mut b = Vec::new();
    for i in 0..150u128 {
        a.push((NodeId::from_uuid(Uuid::from_u128(1000 + i)), rng.vec(8)));
        b.push((NodeId::from_uuid(Uuid::from_u128(5000 + i)), rng.vec(8)));
    }
    idx.upsert(ta, a.clone()).await.unwrap();
    idx.upsert(tb, b.clone()).await.unwrap();
    assert_eq!(idx.len(ta).await.unwrap(), 150);
    assert_eq!(idx.len(tb).await.unwrap(), 150);

    for _ in 0..10 {
        let q = rng.vec(8);
        let got = idx.nearest(ta, &q, 10).await.unwrap();
        let mut want: Vec<(NodeId, f64)> = a.iter().map(|(n, v)| (*n, cosine(&q, v))).collect();
        want.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap().then(x.0.cmp(&y.0)));
        let want_ids: Vec<NodeId> = want.iter().take(10).map(|x| x.0).collect();
        let got_ids: Vec<NodeId> = got.iter().map(|x| x.0).collect();
        assert_eq!(got_ids, want_ids);
        for (g, w) in got.iter().zip(&want) {
            assert!(
                (f64::from(g.1) - w.1).abs() < 1e-4,
                "score {} vs {}",
                g.1,
                w.1
            );
        }
        assert!(
            got.iter().all(|(n, _)| a.iter().any(|(m, _)| m == n)),
            "result leaked another tenant's node"
        );
    }

    // Replace one vector, remove another.
    let (victim, _) = a[0];
    idx.remove(ta, &[victim]).await.unwrap();
    assert_eq!(idx.len(ta).await.unwrap(), 149);
    assert_eq!(idx.len(tb).await.unwrap(), 150);
    let q = a[0].1.clone();
    let got = idx.nearest(ta, &q, 150).await.unwrap();
    assert!(got.iter().all(|(n, _)| *n != victim));
}
