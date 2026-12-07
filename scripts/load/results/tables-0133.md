### Write levels
| session | server | store | env | workload | clients | acked | per s | p50 s | p95 s | errors | work | queued after load | queued0 s | idle s | ack to readable p50/p95/max s (n, >60 s) | missing | leaks | dead | load |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| S1 | pgstore | postgres | {} | write_chat | 1 | 76 | 1.9 | 0.5264 | 0.6291 | - | {"chat:stored":76} | None | 0.0 | 0.0 | 0.8/1.1/1.1 (19, 0) | 0 | 0 | 0 | 1.9 |
| S1 | pgstore | postgres | {} | write_chat | 8 | 563 | 28.15 | 0.169 | 0.6154 | - | {"chat:accepted":563} | leased=6,queued=1269 | 192.3 | 192.3 | 49.9/74.7/80.2 (60, 20) | 0 | 0 | 0 | 0.8 |
| S1 | pgstore | postgres | {} | write_chat | 64 | 348 | 17.4 | 2.1101 | 3.7781 | {"chat_ask:sse_error:head_moved":138,"write_chat:sse_error:head_moved":138} | {"chat:accepted":348} | leased=19,queued=641 | 158.2 | 158.2 | 68.5/114.9/115.4 (60, 37) | 0 | 0 | 0 | 0.7 |
| S1 | pgstore | postgres | {} | write_chat | 1 | 406 | 10.15 | 0.0971 | 0.1298 | - | {"chat:accepted":406} | leased=19,queued=5948 | - | - | -/-/- (-, -) | - | - | 0 | 4.2 |
| S1 | pgstore | postgres | {} | write_chat | 8 | 596 | 23.84 | 0.2426 | 0.779 | - | {"chat:accepted":596} | leased=4,queued=7255 | - | - | -/-/- (-, -) | - | - | 0 | 2.8 |
| S1 | pgstore | postgres | {} | write_chat | 64 | 275 | 13.75 | 2.5279 | 4.7168 | {"chat_ask:sse_error:head_moved":110,"write_chat:sse_error:head_moved":110} | {"chat:accepted":275} | leased=5,queued=7729 | - | - | -/-/- (-, -) | - | - | 0 | 4.3 |
| S1 | pgstore | postgres | {} | write_chat | 1 | 40 | 1.0 | 1.0034 | 1.4201 | - | {"chat:stored":40} | None | 0.0 | 0.0 | 0.4/1.0/1.0 (9, 0) | 0 | 0 | 0 | 1.6 |
| S1 | pgstore | postgres | {} | write_chat | 8 | 619 | 30.95 | 0.159 | 0.5809 | - | {"chat:accepted":619} | leased=5,queued=1420 | 557.7 | 557.7 | 100.7/168.6/181.1 (60, 46) | 0 | 0 | 0 | 0.8 |
| S1 | pgstore | postgres | {} | write_chat | 64 | 343 | 17.15 | 2.0702 | 3.9126 | {"chat_ask:sse_error:head_moved":133,"write_chat:sse_error:head_moved":133} | {"chat:accepted":343} | leased=19,queued=628 | 359.9 | 361.0 | 132.8/252.1/252.8 (60, 51) | 0 | 0 | 0 | 0.9 |
| S1 | pgstore | postgres | {} | write_chat | 8 | 676 | 27.04 | 0.1545 | 0.5454 | - | {"chat:accepted":676} | leased=4,queued=1480 | 1066.4 | 1066.4 | 186.9/318.9/345.1 (60, 55) | 0 | 0 | 0 | 2.2 |

Model calls by purpose during the level window:
- S1 write_chat x1: conflict=80,extraction=80,memory=80,router=80,summary=189
- S1 write_chat x8: conflict=1,extraction=257,memory=8,router=644,summary=2218
- S1 write_chat x64: extraction=21,memory=54,router=550
- S1 write_chat x1: conflict=38,extraction=2,router=427,summary=168
- S1 write_chat x8: conflict=12,extraction=3,router=659,summary=2214
- S1 write_chat x64: extraction=41,memory=8,router=447,summary=36
- S1 write_chat x1: conflict=42,extraction=42,memory=42,router=42,summary=108
- S1 write_chat x8: extraction=89,memory=7,router=720,summary=2510
- S1 write_chat x64: extraction=14,memory=59,router=543
- S1 write_chat x8: extraction=172,memory=8,router=749,summary=1945

### Seeding
| session | target | mode | seeded | secs | rec/s | RSS MB | database MB | queue drain s | missing | leaks | loadavg |
|---|---|---|---|---|---|---|---|---|---|---|---|
| S1 | 2500 | chat | 2500 | 150.9 | 16.6 | 79.3 | 72 | 594.9 | 0 | 0 | 2.46484375 |
| S1 | 1000 | chat | 1000 | 129.1 | 7.7 | 52.6 | 38 | 7.2 | 0 | 0 | 2.0283203125 |

### Seed progress (every report)
| session | records | secs | RSS MB | cpu s | database MB | queue | loadavg | free GB |
|---|---|---|---|---|---|---|---|---|
| S1 | 500 | 16.1 | 38.3 | 23.4 | 17 | leased=8,queued=967 | 4.7744140625 | 22.2 |
| S1 | 1000 | 33.4 | 39.4 | 46.7 | 25 | leased=21,queued=1889 | 6.15478515625 | 22.2 |
| S1 | 1500 | 50.6 | 39.8 | 67.0 | 32 | leased=21,queued=2889 | 6.1337890625 | 22.1 |
| S1 | 2000 | 70.4 | 55.0 | 90.8 | 40 | leased=21,queued=3890 | 5.9521484375 | 22.1 |
| S1 | 2500 | 150.8 | 59.2 | 135.3 | 52 | leased=20,queued=3538 | 2.65869140625 | 22.1 |
| S1 | 500 | 13.4 | 37.7 | 20.1 | 17 | leased=19,queued=953 | 4.271484375 | 22.0 |
| S1 | 1000 | 129.0 | 52.5 | 86.7 | 38 | None | 1.77978515625 | 22.0 |
| S1 | 1500 | 19.6 | 77.8 | 26.9 | 67 | leased=13,queued=983 | 2.81640625 | 22.1 |
| S1 | 2000 | 37.8 | 79.8 | 52.1 | 74 | leased=13,queued=1983 | 3.90185546875 | 22.0 |
| S1 | 2500 | 57.7 | 81.0 | 80.2 | 81 | leased=13,queued=2983 | 6.09326171875 | 22.0 |
| S1 | 3000 | 76.9 | 81.1 | 107.6 | 86 | leased=13,queued=3984 | 6.71923828125 | 22.0 |
| S1 | 3500 | 96.6 | 85.5 | 137.1 | 94 | leased=13,queued=4981 | 6.92138671875 | 22.0 |
| S1 | 4000 | 120.0 | 89.9 | 172.6 | 100 | leased=13,queued=5983 | 6.9140625 | 22.0 |
| S1 | 4500 | 143.8 | 96.3 | 210.0 | 106 | leased=19,queued=6965 | 7.7578125 | 22.0 |
| S1 | 5000 | 166.8 | 99.3 | 246.6 | 113 | leased=19,queued=7967 | 7.94140625 | 22.0 |
| S1 | 5500 | 190.8 | 106.1 | 285.6 | 118 | leased=19,queued=8967 | 7.59423828125 | 22.0 |
| S1 | 6000 | 260.0 | 113.9 | 341.1 | 125 | leased=19,queued=9803 | 4.15478515625 | 21.9 |

### Read and mixed levels
| session | records | workload | clients | ok/s | p50 s | p95 s | p99 s | errors | srv CPU % | threads >10% | RSS MB | load |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| S1 | 1000 | search | 8 | 416.02 | 0.018 | 0.0282 | 0.0537 | - | 121.5 | 4/5 | 134.6 | 1.7 |
| S1 | 1000 | search | 64 | 530.75 | 0.1164 | 0.1825 | 0.2195 | - | 133.8 | 4/5 | 135.0 | 3.3 |
| S1 | 1000 | open | 8 | 552.39 | 0.0131 | 0.0199 | 0.0407 | {"open:4xx:404":280} | 133.4 | 4/8 | 135.1 | 6.8 |
| S1 | 1000 | open | 64 | 644.88 | 0.0933 | 0.1416 | 0.1772 | {"open:4xx:404":305} | 152.1 | 4/13 | 135.3 | 7.3 |
| S1 | 1000 | ask | 8 | 17.75 | 0.4408 | 0.6408 | 0.7436 | - | 171.3 | 4/13 | 136.4 | 7.6 |
| S1 | 1000 | ask | 64 | 21.2 | 2.92 | 4.3265 | 5.4655 | - | 199.5 | 4/8 | 138.0 | 4.8 |
| S1 | 7066 | search | 8 | 157.36 | 0.0437 | 0.0849 | 0.1057 | - | 147.8 | 4/6 | 464.2 | 1.1 |
| S1 | 7066 | search | 64 | 199.82 | 0.2786 | 0.5615 | 0.6118 | - | 156.5 | 4/6 | 464.2 | 3.7 |
| S1 | 7066 | open | 8 | 351.21 | 0.0193 | 0.0468 | 0.0758 | {"open:4xx:404":224} | 144.7 | 4/9 | 464.2 | 4.7 |
| S1 | 7066 | open | 64 | 457.72 | 0.1254 | 0.219 | 0.4266 | {"open:4xx:404":310} | 158.5 | 4/11 | 464.3 | 5.9 |
| S1 | 7066 | ask | 8 | 5.05 | 1.5517 | 1.9855 | 2.1587 | - | 141.1 | 4/7 | 464.8 | 4.1 |
| S1 | 7066 | ask | 64 | 6.8 | 9.4396 | 11.3588 | 12.3016 | - | 139.9 | 4/9 | 464.8 | 4.5 |
| S1 | 7066 | ask | 8 | 5.08 | 1.5752 | 2.1298 | 2.2513 | - | 136.6 | 4/7 | 465.2 | 4.4 |
| S1 | 2498 | search | 8 | 269.06 | 0.0275 | 0.0521 | 0.0787 | - | 123.2 | 4/5 | 262.9 | 2.5 |
| S1 | 2498 | search | 64 | 340.44 | 0.1799 | 0.27 | 0.4695 | - | 142.0 | 4/5 | 262.9 | 4.7 |
| S1 | 2498 | open | 8 | 459.97 | 0.0152 | 0.0275 | 0.053 | {"open:4xx:404":400} | 134.3 | 4/9 | 255.1 | 6.1 |
| S1 | 2498 | open | 64 | 559.92 | 0.1034 | 0.1822 | 0.2525 | {"open:4xx:404":464} | 154.6 | 4/11 | 250.6 | 6.7 |
| S1 | 2498 | ask | 8 | 9.65 | 0.816 | 1.073 | 1.2177 | - | 139.9 | 4/11 | 78.2 | 7.1 |
| S1 | 2498 | ask | 64 | 12.5 | 5.2983 | 6.745 | 8.0645 | - | 156.5 | 4/8 | 79.9 | 4.2 |
| S1 | 2498 | ask | 8 | 7.28 | 1.071 | 1.5071 | 1.6472 | - | 132.1 | 4/8 | 108.7 | 0.8 |

### Restarts

### Guards and other events
- S1: {"event": "snapshot", "seed": 1000, "rss_mb": 42.7, "loadavg": 1.71630859375, "free_gb": 22.0, "cpu_s": 0.9, "jobs": "queued=1", "db_mb": 38, "relations_mb": {"node_text(partitions)": 16.0, "commits": 4.0, "node_versions": 3.8, "usage_events": 2.9, "edge_versions": 1.9, "jobs": 0.8, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 4934, "node_versions": 11432, "edge_versions": 5119, "node_text": 11432, "jobs": 1}, "rss2_mb": null, "t": "09:42:44"}
- S1: {"event": "snapshot", "seed": 1000, "rss_mb": 138.0, "loadavg": 3.525390625, "free_gb": 22.0, "cpu_s": 235.9, "jobs": null, "db_mb": 38, "relations_mb": {"node_text(partitions)": 16.0, "commits": 4.0, "node_versions": 3.8, "usage_events": 3.6, "edge_versions": 1.9, "jobs": 0.3, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 4934, "node_versions": 11432, "edge_versions": 5119, "node_text": 11432, "jobs": 0}, "rss2_mb": null, "t": "09:46:10"}
- S1: {"event": "snapshot", "seed": 1000, "rss_mb": 149.0, "loadavg": 1.6005859375, "free_gb": 22.1, "cpu_s": 491.4, "jobs": null, "db_mb": 61, "relations_mb": {"node_text(partitions)": 27.1, "commits": 7.9, "node_versions": 7.4, "usage_events": 5.9, "edge_versions": 3.9, "jobs": 0.5, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 10035, "node_versions": 22984, "edge_versions": 10529, "node_text": 22984, "jobs": 0}, "rss2_mb": null, "t": "09:55:47"}
- S1: {"event": "end", "rss_mb": 149.0, "data_mb": 29, "t": "09:55:47"}
- S1: {"event": "snapshot", "seed": 7066, "rss_mb": 122.2, "loadavg": 0.9140625, "free_gb": 21.9, "cpu_s": 2.5, "jobs": "leased=20,queued=5278", "db_mb": 154, "relations_mb": {"node_text(partitions)": 76.1, "commits": 20.7, "node_versions": 20.6, "usage_events": 15.6, "edge_versions": 9.1, "jobs": 3.0, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 27131, "node_versions": 63840, "edge_versions": 24948, "node_text": 63840, "jobs": 5298}, "rss2_mb": null, "t": "10:42:13"}
- S1: {"event": "snapshot", "seed": 7066, "rss_mb": 464.8, "loadavg": 4.17822265625, "free_gb": 21.9, "cpu_s": 277.9, "jobs": "leased=19,queued=5095", "db_mb": 156, "relations_mb": {"node_text(partitions)": 77.3, "commits": 21.0, "node_versions": 20.9, "usage_events": 15.9, "edge_versions": 9.2, "jobs": 3.0, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 27381, "node_versions": 64333, "edge_versions": 25344, "node_text": 64333, "jobs": 5114}, "rss2_mb": null, "t": "10:46:30"}
- S1: {"event": "snapshot", "seed": 7066, "rss_mb": 465.7, "loadavg": 6.072265625, "free_gb": 21.9, "cpu_s": 472.7, "jobs": "leased=5,queued=7731", "db_mb": 171, "relations_mb": {"node_text(partitions)": 85.1, "node_versions": 23.5, "commits": 23.4, "usage_events": 17.3, "edge_versions": 9.8, "jobs": 3.0, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 30792, "node_versions": 72574, "edge_versions": 26903, "node_text": 72583, "jobs": 7746}, "rss2_mb": null, "t": "10:49:48"}
- S1: {"event": "end", "rss_mb": 465.7, "data_mb": 86, "t": "10:49:49"}
- S1: {"event": "snapshot", "seed": 2498, "rss_mb": 79.3, "loadavg": 2.5078125, "free_gb": 22.0, "cpu_s": 382.5, "jobs": null, "db_mb": 72, "relations_mb": {"node_text(partitions)": 32.0, "commits": 9.0, "node_versions": 9.0, "usage_events": 6.7, "edge_versions": 4.6, "jobs": 1.6, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 11694, "node_versions": 27557, "edge_versions": 12620, "node_text": 27557, "jobs": 0}, "rss2_mb": null, "t": "11:03:00"}
- S1: {"event": "snapshot", "seed": 2498, "rss_mb": 79.9, "loadavg": 3.21826171875, "free_gb": 22.0, "cpu_s": 603.8, "jobs": null, "db_mb": 71, "relations_mb": {"node_text(partitions)": 32.0, "commits": 9.0, "node_versions": 9.0, "usage_events": 7.1, "edge_versions": 4.6, "jobs": 0.4, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 11694, "node_versions": 27557, "edge_versions": 12620, "node_text": 27557, "jobs": 0}, "rss2_mb": null, "t": "11:06:25"}
- S1: {"event": "snapshot", "seed": 2498, "rss_mb": 108.7, "loadavg": 1.2744140625, "free_gb": 22.0, "cpu_s": 1118.3, "jobs": null, "db_mb": 100, "relations_mb": {"node_text(partitions)": 48.6, "commits": 12.9, "node_versions": 12.8, "usage_events": 9.5, "edge_versions": 6.7, "jobs": 0.6, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 16802, "node_versions": 39443, "edge_versions": 18197, "node_text": 39443, "jobs": 0}, "rss2_mb": null, "t": "11:25:33"}
- S1: {"event": "snapshot", "seed": 2498, "rss_mb": 131.0, "loadavg": 1.2236328125, "free_gb": 22.0, "cpu_s": 1695.4, "jobs": null, "db_mb": 118, "relations_mb": {"node_text(partitions)": 59.0, "node_versions": 15.3, "commits": 15.3, "usage_events": 11.2, "edge_versions": 8.0, "jobs": 0.8, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 20187, "node_versions": 47457, "edge_versions": 21918, "node_text": 47457, "jobs": 0}, "rss2_mb": null, "t": "11:45:15"}
- S1: {"event": "end", "rss_mb": 131.0, "data_mb": 45, "t": "11:45:16"}
- S1: {"event": "snapshot", "seed": 998, "rss_mb": 52.6, "loadavg": 2.0283203125, "free_gb": 22.0, "cpu_s": 92.2, "jobs": null, "db_mb": 38, "relations_mb": {"node_text(partitions)": 16.0, "commits": 4.0, "node_versions": 3.8, "usage_events": 2.9, "edge_versions": 1.9, "jobs": 0.8, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 4934, "node_versions": 11432, "edge_versions": 5119, "node_text": 11432, "jobs": 0}, "rss2_mb": null, "t": "09:42:32"}
- S1: {"event": "end", "rss_mb": 52.6, "data_mb": 7, "t": "09:42:32"}

### Second server rows (cpu seconds used during the level by each process)

### Branch operations (ontology proposal, branch list, diff, merge; seconds)
| session | records | round | propose | list branches | diff | merge | statuses (propose/list/diff/merge) |
|---|---|---|---|---|---|---|---|
| S1 | 1000 | 1 | 0.07 | 0.01 | 0.26 | 0.02 | 201/200/200/200 |
| S1 | 1000 | 2 | 0.02 | 0.01 | 0.24 | 0.02 | 201/200/200/200 |
| S1 | 7066 | 1 | 0.03 | 0.0 | 1.21 | 0.08 | 201/200/200/200 |
| S1 | 7066 | 2 | 0.01 | 0.0 | 1.14 | 0.08 | 201/200/200/200 |
| S1 | 2498 | 1 | 0.01 | 0.0 | 0.53 | 0.04 | 201/200/200/200 |
| S1 | 2498 | 2 | 0.01 | 0.01 | 0.48 | 0.04 | 201/200/200/200 |

### SQL probes (the store's own queries, EXPLAIN ANALYZE at the size reached)

S1 at 1000 records:
- types: 0.034 s wall; Claim|1996 | CaptureProposal|1996 | Pack|1984 | Thread|1431 | IngestMarker|998 | Source|998 | Turn|998 | ThreadSummary|380 | Scope|312 | Company|206 | Person|129 | Role|3 | 
- search_selective (one item word): 0.029 s wall; Planning Time: 1.172 ms; Execution Time: 0.372 ms
- search_broad (marker, recorded, team): 0.071 s wall; Planning Time: 1.258 ms; Execution Time: 38.632 ms
- whole type: count of live Claim nodes, newest versions: 0.032 s wall; 998 | 
- whole type with props, Source (loaded by every write transaction, graph/src/tx.rs 79): rows, bytes: 0.038 s wall; 998|372078 | 
- whole type with props, Scope (every write and read, `scopes_at`): rows, bytes: 0.032 s wall; 312|30487 | 
- all nodes (what diff and merge load): count: 1.605 s wall; 6139 | 
- nodes_by_prop: indexes exist and are valid (definition): 0.028 s wall; 1 partition indexes, definition: CREATE INDEX node_text_props ON ONLY public.node_text USING gin (props jsonb_path_ops) WITH (fastupdate=off) | 
- nodes_by_prop: indexes valid: 0.032 s wall; 1 valid of 1 | 
- nodes_by_prop: EXPLAIN ANALYZE of the store's statement, a subject, enable_seqscan off: 0.033 s wall; Planning Time: 1.492 ms; Execution Time: 2.377 ms
- nodes_by_prop: same, the most claimed subject: 0.034 s wall; Planning Time: 1.459 ms; Execution Time: 2.392 ms

S1 at 1000 records:
- pg_stat_user_indexes (this database, since stats reset): 0.031 s wall; idx_scan_total=0 tup_read=0 indexes=0 | 

S1 at 1000 records:
- pg_stat_user_indexes (this database, since stats reset): 0.039 s wall; idx_scan_total=0 tup_read=0 indexes=0 | 

S1 at 7066 records:
- types: 0.036 s wall; CaptureProposal|14193 | Thread|10180 | Claim|8826 | Pack|8393 | Turn|7127 | Source|7066 | IngestMarker|4403 | ThreadSummary|2646 | Scope|666 | Company|207 | Person|129 | Role|3 | 
- search_selective (one item word): 0.027 s wall; Planning Time: 1.082 ms; Execution Time: 2.341 ms
- search_broad (marker, recorded, team): 0.27 s wall; Planning Time: 1.067 ms; Execution Time: 245.388 ms
- whole type: count of live Claim nodes, newest versions: 0.042 s wall; 4423 | 
- whole type with props, Source (loaded by every write transaction, graph/src/tx.rs 79): rows, bytes: 0.068 s wall; 7066|2640092 | 
- whole type with props, Scope (every write and read, `scopes_at`): rows, bytes: 0.033 s wall; 666|71905 | 
- all nodes (what diff and merge load): count: 0.446 s wall; 32293 | 
- nodes_by_prop: indexes exist and are valid (definition): 0.027 s wall; 1 partition indexes, definition: CREATE INDEX node_text_props ON ONLY public.node_text USING gin (props jsonb_path_ops) WITH (fastupdate=off) | 
- nodes_by_prop: indexes valid: 0.026 s wall; 1 valid of 1 | 
- nodes_by_prop: EXPLAIN ANALYZE of the store's statement, a subject, enable_seqscan off: 0.029 s wall; Planning Time: 0.935 ms; Execution Time: 3.401 ms
- nodes_by_prop: same, the most claimed subject: 0.027 s wall; Planning Time: 0.923 ms; Execution Time: 3.258 ms

S1 at 7066 records:
- pg_stat_user_indexes (this database, since stats reset): 0.024 s wall; props_idx scans=8 tuples_read=336; node_versions_ty scans=234258 tuples_read=418362079 | 

S1 at 7066 records:
- pg_stat_user_indexes (this database, since stats reset): 0.04 s wall; props_idx scans=8 tuples_read=336; node_versions_ty scans=259261 tuples_read=507958160 | 

S1 at 7066 records:
- types: 0.061 s wall; CaptureProposal|16959 | Thread|12131 | Claim|9130 | Pack|8701 | Turn|8535 | Source|8424 | IngestMarker|4565 | ThreadSummary|3066 | Scope|789 | Company|207 | Person|129 | Role|3 | 
- search_selective (one item word): 0.048 s wall; Planning Time: 1.554 ms; Execution Time: 7.184 ms
- search_broad (marker, recorded, team): 0.346 s wall; Planning Time: 1.662 ms; Execution Time: 313.636 ms
- whole type: count of live Claim nodes, newest versions: 0.085 s wall; 4568 | 
- whole type with props, Source (loaded by every write transaction, graph/src/tx.rs 79): rows, bytes: 0.105 s wall; 8424|3147087 | 
- whole type with props, Scope (every write and read, `scopes_at`): rows, bytes: 0.037 s wall; 789|86296 | 
- all nodes (what diff and merge load): count: 0.359 s wall; 37086 | 
- nodes_by_prop: indexes exist and are valid (definition): 0.032 s wall; 1 partition indexes, definition: CREATE INDEX node_text_props ON ONLY public.node_text USING gin (props jsonb_path_ops) WITH (fastupdate=off) | 
- nodes_by_prop: indexes valid: 0.032 s wall; 1 valid of 1 | 
- nodes_by_prop: EXPLAIN ANALYZE of the store's statement, a subject, enable_seqscan off: 0.035 s wall; Planning Time: 0.973 ms; Execution Time: 3.536 ms
- nodes_by_prop: same, the most claimed subject: 0.032 s wall; Planning Time: 0.984 ms; Execution Time: 4.095 ms

S1 at 2498 records:
- types: 0.034 s wall; CaptureProposal|4997 | Claim|4996 | Pack|4756 | Thread|3607 | Turn|2499 | IngestMarker|2498 | Source|2498 | ThreadSummary|981 | Scope|386 | Company|206 | Person|129 | Role|3 | 
- search_selective (one item word): 0.027 s wall; Planning Time: 0.970 ms; Execution Time: 1.350 ms
- search_broad (marker, recorded, team): 0.116 s wall; Planning Time: 0.968 ms; Execution Time: 88.202 ms
- whole type: count of live Claim nodes, newest versions: 0.034 s wall; 2498 | 
- whole type with props, Source (loaded by every write transaction, graph/src/tx.rs 79): rows, bytes: 0.041 s wall; 2498|933368 | 
- whole type with props, Scope (every write and read, `scopes_at`): rows, bytes: 0.032 s wall; 386|39145 | 
- all nodes (what diff and merge load): count: 0.096 s wall; 13868 | 
- nodes_by_prop: indexes exist and are valid (definition): 0.027 s wall; 1 partition indexes, definition: CREATE INDEX node_text_props ON ONLY public.node_text USING gin (props jsonb_path_ops) WITH (fastupdate=off) | 
- nodes_by_prop: indexes valid: 0.027 s wall; 1 valid of 1 | 
- nodes_by_prop: EXPLAIN ANALYZE of the store's statement, a subject, enable_seqscan off: 0.034 s wall; Planning Time: 1.068 ms; Execution Time: 1.986 ms
- nodes_by_prop: same, the most claimed subject: 0.031 s wall; Planning Time: 1.228 ms; Execution Time: 2.565 ms

S1 at 2498 records:
- pg_stat_user_indexes (this database, since stats reset): 0.027 s wall; props_idx scans=4 tuples_read=132; node_versions_ty scans=90166 tuples_read=82635142 | 

S1 at 2498 records:
- pg_stat_user_indexes (this database, since stats reset): 0.026 s wall; props_idx scans=4 tuples_read=132; node_versions_ty scans=161435 tuples_read=246557695 | 

S1 at 2498 records:
- pg_stat_user_indexes (this database, since stats reset): 0.037 s wall; props_idx scans=4 tuples_read=132; node_versions_ty scans=216705 tuples_read=406526933 | 

S1 at 2498 records:
- types: 0.04 s wall; CaptureProposal|8757 | Claim|8688 | Pack|8256 | Thread|6235 | Turn|4413 | IngestMarker|4344 | Source|4344 | ThreadSummary|1546 | Scope|535 | Company|206 | Person|129 | Role|3 | 
- search_selective (one item word): 0.033 s wall; Planning Time: 1.115 ms; Execution Time: 0.864 ms
- search_broad (marker, recorded, team): 0.198 s wall; Planning Time: 1.101 ms; Execution Time: 167.591 ms
- whole type: count of live Claim nodes, newest versions: 0.049 s wall; 4344 | 
- whole type with props, Source (loaded by every write transaction, graph/src/tx.rs 79): rows, bytes: 0.06 s wall; 4344|1624431 | 
- whole type with props, Scope (every write and read, `scopes_at`): rows, bytes: 0.037 s wall; 535|56578 | 
- all nodes (what diff and merge load): count: 0.131 s wall; 23606 | 
- nodes_by_prop: indexes exist and are valid (definition): 0.03 s wall; 1 partition indexes, definition: CREATE INDEX node_text_props ON ONLY public.node_text USING gin (props jsonb_path_ops) WITH (fastupdate=off) | 
- nodes_by_prop: indexes valid: 0.043 s wall; 1 valid of 1 | 
- nodes_by_prop: EXPLAIN ANALYZE of the store's statement, a subject, enable_seqscan off: 0.034 s wall; Planning Time: 1.172 ms; Execution Time: 3.601 ms
- nodes_by_prop: same, the most claimed subject: 0.045 s wall; Planning Time: 1.115 ms; Execution Time: 3.848 ms

### Database size at snapshots (MB; relations are table + TOAST + indexes)
- S1 at 1000: database 38 MB, RSS 42.7 MB, free 22.0 GB, rows {'commits': 4934, 'node_versions': 11432, 'edge_versions': 5119, 'node_text': 11432, 'jobs': 1}, relations {'node_text(partitions)': 16.0, 'commits': 4.0, 'node_versions': 3.8, 'usage_events': 2.9, 'edge_versions': 1.9, 'jobs': 0.8, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 1000: database 38 MB, RSS 138.0 MB, free 22.0 GB, rows {'commits': 4934, 'node_versions': 11432, 'edge_versions': 5119, 'node_text': 11432, 'jobs': 0}, relations {'node_text(partitions)': 16.0, 'commits': 4.0, 'node_versions': 3.8, 'usage_events': 3.6, 'edge_versions': 1.9, 'jobs': 0.3, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 1000: database 61 MB, RSS 149.0 MB, free 22.1 GB, rows {'commits': 10035, 'node_versions': 22984, 'edge_versions': 10529, 'node_text': 22984, 'jobs': 0}, relations {'node_text(partitions)': 27.1, 'commits': 7.9, 'node_versions': 7.4, 'usage_events': 5.9, 'edge_versions': 3.9, 'jobs': 0.5, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 7066: database 154 MB, RSS 122.2 MB, free 21.9 GB, rows {'commits': 27131, 'node_versions': 63840, 'edge_versions': 24948, 'node_text': 63840, 'jobs': 5298}, relations {'node_text(partitions)': 76.1, 'commits': 20.7, 'node_versions': 20.6, 'usage_events': 15.6, 'edge_versions': 9.1, 'jobs': 3.0, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 7066: database 156 MB, RSS 464.8 MB, free 21.9 GB, rows {'commits': 27381, 'node_versions': 64333, 'edge_versions': 25344, 'node_text': 64333, 'jobs': 5114}, relations {'node_text(partitions)': 77.3, 'commits': 21.0, 'node_versions': 20.9, 'usage_events': 15.9, 'edge_versions': 9.2, 'jobs': 3.0, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 7066: database 171 MB, RSS 465.7 MB, free 21.9 GB, rows {'commits': 30792, 'node_versions': 72574, 'edge_versions': 26903, 'node_text': 72583, 'jobs': 7746}, relations {'node_text(partitions)': 85.1, 'node_versions': 23.5, 'commits': 23.4, 'usage_events': 17.3, 'edge_versions': 9.8, 'jobs': 3.0, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 2498: database 72 MB, RSS 79.3 MB, free 22.0 GB, rows {'commits': 11694, 'node_versions': 27557, 'edge_versions': 12620, 'node_text': 27557, 'jobs': 0}, relations {'node_text(partitions)': 32.0, 'commits': 9.0, 'node_versions': 9.0, 'usage_events': 6.7, 'edge_versions': 4.6, 'jobs': 1.6, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 2498: database 71 MB, RSS 79.9 MB, free 22.0 GB, rows {'commits': 11694, 'node_versions': 27557, 'edge_versions': 12620, 'node_text': 27557, 'jobs': 0}, relations {'node_text(partitions)': 32.0, 'commits': 9.0, 'node_versions': 9.0, 'usage_events': 7.1, 'edge_versions': 4.6, 'jobs': 0.4, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 2498: database 100 MB, RSS 108.7 MB, free 22.0 GB, rows {'commits': 16802, 'node_versions': 39443, 'edge_versions': 18197, 'node_text': 39443, 'jobs': 0}, relations {'node_text(partitions)': 48.6, 'commits': 12.9, 'node_versions': 12.8, 'usage_events': 9.5, 'edge_versions': 6.7, 'jobs': 0.6, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 2498: database 118 MB, RSS 131.0 MB, free 22.0 GB, rows {'commits': 20187, 'node_versions': 47457, 'edge_versions': 21918, 'node_text': 47457, 'jobs': 0}, relations {'node_text(partitions)': 59.0, 'node_versions': 15.3, 'commits': 15.3, 'usage_events': 11.2, 'edge_versions': 8.0, 'jobs': 0.8, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 998: database 38 MB, RSS 52.6 MB, free 22.0 GB, rows {'commits': 4934, 'node_versions': 11432, 'edge_versions': 5119, 'node_text': 11432, 'jobs': 0}, relations {'node_text(partitions)': 16.0, 'commits': 4.0, 'node_versions': 3.8, 'usage_events': 2.9, 'edge_versions': 1.9, 'jobs': 0.8, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}

### Privacy read-back (every verify of every row: acknowledged writes read back as their author or admin, as a second person, broad searches by five people)
- read-backs: 9, acknowledged writes read back: 6405, leaks: 0, missing: 0
