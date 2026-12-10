//! Measurement for spec 0142 (not part of `cargo test`):
//!
//!     cargo run --release -p ko-index --example text_measure -- DIR CORPUS SIZE
//!
//! CORPUS is `template` or `varied` (equivalent to the two corpora of spike 0138, from a
//! fixed seed), SIZE the number of Claim nodes (plus one Source node per ten). Builds the
//! index in DIR (which must not exist), measures, prints one block, and leaves DIR in
//! place for the caller to remove.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ko_index::{TantivyTextIndex, TextIndex, text_doc_of, text_tokens};
use ko_kernel::{LabelSet, Node, NodeId, TenantId, TypeName};
use serde_json::json;

const FUNC: &str = "the of and to a in is that it for was on with as be by at this have from or an are not but had they which \
you were all we there their been has when who will more no if out so said what up its about than into them can only \
other new some could time these two may then do first any my now such like our over man me even most made after also \
did many before must through back years where much your way well down should because each just those people how too \
little state good very make world still own see men work long get here between both life being under never day same \
another know while last might us great old year off come since against go came right used take three";

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

enum Kind {
    Template,
    Varied { words: Vec<String>, cum: Vec<f64> },
}

struct Corpus {
    kind: Kind,
    rng: Rng,
    seq: usize,
}

fn make_vocab(n: usize, func: &[&str]) -> Vec<String> {
    let mut r = Rng(139);
    let cons: Vec<char> = "bcdfghjklmnprstvwz".chars().collect();
    let vows: Vec<char> = "aeiou".chars().collect();
    let mut seen: std::collections::HashSet<String> =
        func.iter().map(|s| (*s).to_owned()).collect();
    seen.insert("fact".into());
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let syl = [2, 3, 3, 4][r.below(4)];
        let mut w = String::new();
        for _ in 0..syl {
            w.push(cons[r.below(cons.len())]);
            w.push(vows[r.below(vows.len())]);
            if r.unit() < 0.3 {
                w.push(['n', 'r', 's', 'l'][r.below(4)]);
            }
        }
        if seen.insert(w.clone()) {
            out.push(w);
        }
    }
    out
}

impl Corpus {
    fn new(name: &str) -> Self {
        let kind = if name == "template" {
            Kind::Template
        } else {
            let func: Vec<&str> = FUNC.split_whitespace().collect();
            let vocab = make_vocab(30_000, &func);
            let fw: Vec<f64> = (0..func.len()).map(|r| 1.0 / (r as f64 + 1.0)).collect();
            let cw: Vec<f64> = (0..vocab.len()).map(|r| 1.0 / (r as f64 + 1.0)).collect();
            let (fs, cs): (f64, f64) = (fw.iter().sum(), cw.iter().sum());
            let mut cum = Vec::new();
            let mut t = 0.0;
            for w in fw
                .iter()
                .map(|x| 0.45 * x / fs)
                .chain(cw.iter().map(|x| 0.55 * x / cs))
            {
                t += w;
                cum.push(t);
            }
            let words = func.iter().map(|s| (*s).to_owned()).chain(vocab).collect();
            Kind::Varied { words, cum }
        };
        Self {
            kind,
            rng: Rng(138),
            seq: 0,
        }
    }

    fn statement(&mut self) -> String {
        match &self.kind {
            Kind::Template => {
                self.seq += 1;
                let item = self.rng.below(200);
                let site =
                    ["annex", "depot", "harbour", "plant", "campus", "yard"][self.rng.below(6)];
                let who = self.rng.below(8);
                format!(
                    "FACT Marker Wc1x{who}x{}z was recorded by the item{item} team at the {site}.",
                    self.seq
                )
            }
            Kind::Varied { words, cum } => {
                let n = 8 + self.rng.below(18);
                let total = cum[cum.len() - 1];
                let mut s = String::new();
                for i in 0..n {
                    let u = self.rng.unit() * total;
                    let k = cum.partition_point(|c| *c < u).min(words.len() - 1);
                    if i > 0 {
                        s.push(' ');
                    }
                    s.push_str(&words[k]);
                }
                s
            }
        }
    }
}

fn claim_node(statement: &str) -> Node {
    let mut h = std::hash::DefaultHasher::new();
    statement.hash(&mut h);
    let uid = format!("{:012x}", h.finish() >> 16);
    let props: BTreeMap<String, serde_json::Value> = [
        ("statement".to_owned(), json!(statement)),
        ("kind".to_owned(), json!("fact")),
        ("predicate".to_owned(), json!(format!("fact_{uid}"))),
        ("object_value".to_owned(), json!(uid)),
    ]
    .into_iter()
    .collect();
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Claim"),
        props,
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn source_node(statement: &str) -> Node {
    let props: BTreeMap<String, serde_json::Value> = [
        ("text".to_owned(), json!(statement)),
        ("title".to_owned(), json!("doc")),
    ]
    .into_iter()
    .collect();
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Source"),
        props,
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

fn status_kb(key: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(key))
                .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        })
        .unwrap_or(0)
}

fn dir_size(p: &Path) -> u64 {
    std::fs::read_dir(p)
        .map(|rd| {
            rd.flatten()
                .map(|e| {
                    let p = e.path();
                    if p.is_dir() {
                        dir_size(&p)
                    } else {
                        e.metadata().map(|m| m.len()).unwrap_or(0)
                    }
                })
                .sum()
        })
        .unwrap_or(0)
}

fn pct(v: &mut [f64], q: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() as f64 * q).ceil() as usize).clamp(1, v.len()) - 1]
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn segments(dir: &Path) -> usize {
    tantivy::Index::open_in_dir(dir)
        .and_then(|i| i.searchable_segment_ids())
        .map_or(0, |v| v.len())
}

fn mib(kb: u64) -> f64 {
    kb as f64 / 1024.0
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args[1] == "reopen" {
        // reopen DIR TENANT: resident memory of a process that only opens an index and
        // searches it (whole statements are not available here: single common words).
        let ix = TantivyTextIndex::open(Path::new(&args[2])).unwrap();
        let t: TenantId = args[3].parse().unwrap();
        println!(
            "reopened: {} docs, RSS {:.0} MiB",
            ix.len(t).await.unwrap(),
            mib(status_kb("VmRSS:"))
        );
        let qs = [
            "the of and",
            "kasa mido",
            "was recorded by the team",
            "the",
            "time people year",
        ];
        for _ in 0..200 {
            for q in qs {
                ix.search(t, q, None, 32).await.unwrap();
            }
        }
        println!(
            "after 1,000 searches: RSS {:.0} MiB, peak {:.0} MiB",
            mib(status_kb("VmRSS:")),
            mib(status_kb("VmHWM:"))
        );
        return;
    }
    let (dir, corpus, size): (&str, &str, usize) =
        (&args[1], &args[2], args[3].parse().expect("size"));
    assert!(!Path::new(dir).exists(), "DIR must not exist");
    let ix = Arc::new(TantivyTextIndex::open(Path::new(dir)).unwrap());
    let t = TenantId::new();
    let tdir = Path::new(dir).join(t.to_string());

    // Which statements become queries: 400 positions drawn with a fixed seed.
    let mut qr = Rng(1138 + size as u64);
    let mut pick: Vec<usize> = (0..400).map(|_| qr.below(size)).collect();
    pick.sort_unstable();
    let mut c = Corpus::new(corpus);
    let rss0 = status_kb("VmRSS:");

    // Build: everything upserted in batches of 5,000, one set_commit at the end.
    let t0 = Instant::now();
    let mut batch = Vec::new();
    let mut statements: Vec<String> = Vec::new();
    let mut next_pick = 0;
    let mut total_docs = 0usize;
    for i in 0..size {
        let st = c.statement();
        while next_pick < pick.len() && pick[next_pick] == i {
            statements.push(st.clone());
            next_pick += 1;
        }
        batch.push(text_doc_of(&claim_node(&st)).unwrap());
        if i % 10 == 0 {
            batch.push(text_doc_of(&source_node(&c.statement())).unwrap());
        }
        if batch.len() >= 5_000 {
            total_docs += batch.len();
            ix.upsert(t, std::mem::take(&mut batch)).await.unwrap();
        }
    }
    total_docs += batch.len();
    ix.upsert(t, batch).await.unwrap();
    ix.set_commit(t, ko_kernel::CommitId::new("build"))
        .await
        .unwrap();
    let build = t0.elapsed();
    let seg_at_commit = segments(&tdir);
    let t1 = Instant::now();
    ix.settle(t).await.unwrap();
    let settle = t1.elapsed();
    assert_eq!(ix.len(t).await.unwrap(), total_docs);
    let rss_build = status_kb("VmRSS:");
    let hwm_build = status_kb("VmHWM:");
    let disk = dir_size(&tdir);
    println!("## {corpus} {size} (tenant {t})");
    println!(
        "docs {total_docs}; build {:.1} s (upsert + set_commit; {} segments right after), merges settling {:.1} s more, {} segments; disk {:.1} MiB; RSS {:.0} MiB (baseline {:.0}), peak RSS {:.0} MiB",
        build.as_secs_f64(),
        seg_at_commit,
        settle.as_secs_f64(),
        segments(&tdir),
        disk as f64 / 1048576.0,
        mib(rss_build),
        mib(rss0),
        mib(hwm_build),
    );

    // Queries.
    let whole: Vec<String> = statements[..200]
        .iter()
        .map(|s| text_tokens(s).into_iter().collect::<Vec<_>>().join(" "))
        .collect();
    let mut short = Vec::new();
    let mut sr = Rng(77);
    for s in &statements[200..400] {
        let w: Vec<String> = text_tokens(s).into_iter().collect();
        let n = 1 + sr.below(3);
        let mut chosen = Vec::new();
        for _ in 0..n.min(w.len()) {
            let x = &w[sr.below(w.len())];
            if !chosen.contains(x) {
                chosen.push(x.clone());
            }
        }
        short.push(chosen.join(" "));
    }
    let claim = [TypeName::new("Claim")];
    println!(
        "| queries | filter | limit | single p50 / p95 ms | 8 concurrent p50 / p95 ms | wall for 1,600 queries |"
    );
    println!("|---|---|---|---|---|---|");
    for (label, qs) in [("whole statements", &whole), ("short (1-3 words)", &short)] {
        for filter in [true, false] {
            for limit in [8usize, 32] {
                let types: Option<Vec<TypeName>> = filter.then(|| claim.to_vec());
                // One untimed pass to warm the page cache.
                for q in qs.iter() {
                    ix.search(t, q, types.as_deref(), limit).await.unwrap();
                }
                let mut lat = Vec::new();
                for q in qs.iter() {
                    let s = Instant::now();
                    let r = ix.search(t, q, types.as_deref(), limit).await.unwrap();
                    lat.push(ms(s.elapsed()));
                    assert!(r.len() <= limit);
                }
                let (p50, p95) = (pct(&mut lat.clone(), 0.5), pct(&mut lat, 0.95));
                // 8 searchers at once, each running all 200 queries from its own offset.
                let wall = Instant::now();
                let mut tasks = Vec::new();
                for k in 0..8 {
                    let ix = ix.clone();
                    let qs = qs.clone();
                    let types = types.clone();
                    tasks.push(tokio::spawn(async move {
                        let mut lat = Vec::new();
                        for j in 0..qs.len() {
                            let q = &qs[(j + k * 25) % qs.len()];
                            let s = Instant::now();
                            ix.search(t, q, types.as_deref(), limit).await.unwrap();
                            lat.push(ms(s.elapsed()));
                        }
                        lat
                    }));
                }
                let mut all = Vec::new();
                for h in tasks {
                    all.extend(h.await.unwrap());
                }
                let wall = wall.elapsed();
                let (c50, c95) = (pct(&mut all.clone(), 0.5), pct(&mut all, 0.95));
                println!(
                    "| {label} | {} | {limit} | {p50:.2} / {p95:.2} | {c50:.2} / {c95:.2} | {:.2} s |",
                    if filter { "Claim" } else { "none" },
                    wall.as_secs_f64()
                );
            }
        }
    }

    // Apply cost: one commit of 1 and of 20 documents (new nodes, and in the 20 case half
    // replacing nodes already in the index is not possible without their ids, so all new),
    // including set_commit.
    for n in [1usize, 20] {
        let mut lat = Vec::new();
        for r in 0..30 {
            let docs: Vec<_> = (0..n)
                .map(|_| text_doc_of(&claim_node(&c.statement())).unwrap())
                .collect();
            let s = Instant::now();
            ix.upsert(t, docs).await.unwrap();
            ix.set_commit(t, ko_kernel::CommitId::new(format!("a{n}-{r}")))
                .await
                .unwrap();
            lat.push(ms(s.elapsed()));
        }
        let mean = lat.iter().sum::<f64>() / lat.len() as f64;
        println!(
            "apply {n} doc(s) + set_commit, 30 commits: mean {mean:.1} ms, p50 {:.1}, p95 {:.1}, max {:.1}; segments now {}",
            pct(&mut lat.clone(), 0.5),
            pct(&mut lat.clone(), 0.95),
            pct(&mut lat, 1.0),
            segments(&tdir)
        );
    }
    // Replacing existing documents: the documents of picked statements are re-upserted
    // under fresh ids here, so this repeats the new-document cost; replacement of a known
    // id costs one more delete term, measured separately below.
    let probe = text_doc_of(&claim_node(&c.statement())).unwrap();
    ix.upsert(t, vec![probe.clone()]).await.unwrap();
    ix.set_commit(t, ko_kernel::CommitId::new("probe"))
        .await
        .unwrap();
    let mut lat = Vec::new();
    for r in 0..30 {
        let mut d = probe.clone();
        d.text = format!("{} edit{r}", d.text);
        let s = Instant::now();
        ix.upsert(t, vec![d]).await.unwrap();
        ix.set_commit(t, ko_kernel::CommitId::new(format!("r{r}")))
            .await
            .unwrap();
        lat.push(ms(s.elapsed()));
    }
    println!(
        "replace 1 existing doc + set_commit, 30 commits: p50 {:.1} ms, p95 {:.1}",
        pct(&mut lat.clone(), 0.5),
        pct(&mut lat, 0.95)
    );
    println!(
        "after all: RSS {:.0} MiB, peak {:.0} MiB, disk {:.1} MiB",
        mib(status_kb("VmRSS:")),
        mib(status_kb("VmHWM:")),
        dir_size(&tdir) as f64 / 1048576.0
    );
}
