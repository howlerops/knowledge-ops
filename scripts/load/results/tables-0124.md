### Write levels
| session | server | store | env | workload | clients | acked | per s | p50 s | p95 s | errors | work | queued after load | queued0 s | idle s | ack to readable p50/p95/max s (n, >60 s) | missing | leaks | dead | load |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| S1 | pgstore | postgres | {} | write_chat | 1 | 30 | 0.75 | 1.3151 | 1.5008 | - | {"chat:stored":30} | None | 0.0 | 0.0 | 0.2/1.1/1.1 (7, 0) | 0 | 0 | 0 | 6.9 |
| S1 | pgstore | postgres | {} | write_chat | 8 | 438 | 21.9 | 0.2099 | 0.8648 | - | {"chat:accepted":438} | leased=19,queued=980 | 115.0 | 115.0 | 51.8/71.5/71.8 (60, 22) | 0 | 0 | 0 | 3.7 |
| S1 | pgstore | postgres | {} | write_chat | 64 | 125 | 6.25 | 6.9907 | 10.7625 | {"chat_ask:sse_error:head_moved":33,"write_chat:sse_error:head_moved":33} | {"chat:accepted":125} | leased=2,queued=225 | 28.0 | 28.0 | 19.4/24.1/24.6 (29, 0) | 0 | 0 | 0 | 1.8 |
| S1 | pgstore | postgres | {} | write_chat | 1 | 5 | 0.13 | 7.4469 | 11.8477 | - | {"chat:stored":5} | leased=1 | 0.0 | 7.3 | 0.1/0.1/0.1 (1, 0) | 0 | 0 | 0 | 8.8 |
| S1 | pgstore | postgres | {} | write_chat | 8 | 267 | 13.35 | 0.3853 | 1.2322 | - | {"chat:accepted":267} | leased=6,queued=600 | 236.0 | 236.0 | 107.2/185.0/201.3 (60, 45) | 0 | 0 | 0 | 4.2 |
| S1 | pgstore | postgres | {} | write_chat | 64 | 48 | 2.4 | 14.7149 | 19.5604 | {"chat_ask:sse_error:head_moved":2,"write_chat:sse_error:head_moved":2} | {"chat:accepted":48} | leased=2,queued=89 | 34.2 | 34.2 | 21.8/30.5/30.5 (11, 0) | 0 | 0 | 0 | 1.4 |
| S1 | pgstore | postgres | {} | write_chat | 1 | 4 | 0.1 | 9.4217 | 10.5361 | - | {"chat:stored":4} | leased=1 | 0.0 | 5.2 | 0.5/0.5/0.5 (1, 0) | 0 | 0 | 0 | 5.3 |
| S1 | pgstore | postgres | {} | write_chat | 8 | 223 | 11.15 | 0.3986 | 1.0606 | - | {"chat:accepted":223} | leased=5,queued=510 | 265.2 | 265.2 | 132.4/252.8/253.4 (60, 46) | 0 | 0 | 0 | 1.4 |
| S1 | pgstore | postgres | {} | write_chat | 64 | 17 | 0.85 | 15.5504 | 21.0159 | - | {"chat:accepted":17} | leased=8,queued=45 | 11.4 | 11.4 | 6.8/7.4/7.4 (4, 0) | 0 | 0 | 0 | 0.6 |
| S1 | pgstore | postgres | {} | write_chat | 8 | 218 | 8.72 | 0.5747 | 1.427 | - | {"chat:accepted":218} | leased=4,queued=466 | 251.9 | 251.9 | 115.0/218.9/220.3 (54, 44) | 0 | 0 | 0 | 1.1 |

Model calls by purpose during the level window:
- S1 write_chat x1: answer=37,conflict=32,extraction=32,memory=32,router=32,summary=70
- S1 write_chat x8: conflict=1,extraction=241,memory=8,router=507,summary=1800
- S1 write_chat x64: extraction=55,memory=31,router=219
- S1 write_chat x1: answer=53,conflict=6,extraction=6,memory=6,router=6,summary=10
- S1 write_chat x8: extraction=90,memory=7,router=310,summary=1195
- S1 write_chat x64: extraction=14,memory=29,router=110
- S1 write_chat x1: conflict=5,extraction=5,memory=5,router=5,summary=8
- S1 write_chat x8: extraction=77,memory=8,router=264,summary=770
- S1 write_chat x64: extraction=3,memory=40,router=76
- S1 write_chat x8: extraction=80,memory=7,router=242,summary=676

### Seeding
| session | target | mode | seeded | secs | rec/s | RSS MB | database MB | queue drain s | missing | leaks | loadavg |
|---|---|---|---|---|---|---|---|---|---|---|---|
| S1 | 1000 | chat | 1000 | 135.4 | 7.4 | 209.6 | 37 | 8.1 | 0 | 0 | 1.81787109375 |
| S1 | 6009 | chat | 4353 | 383.5 | 11.4 | 1075.4 | 157 | 2529.2 | 0 | 0 | 1.9296875 |
| S1 | 8000 | chat | 1636 | 143.0 | 11.4 | 1341.6 | 212 | 1728.5 | 0 | 0 | 1.9404296875 |

### Seed progress (every report)
| session | records | secs | RSS MB | cpu s | database MB | queue | loadavg | free GB |
|---|---|---|---|---|---|---|---|---|
| S1 | 500 | 21.4 | 42.2 | 32.8 | 17 | leased=19,queued=930 | 3.15625 | 17.5 |
| S1 | 1000 | 135.3 | 209.5 | 102.7 | 37 | None | 1.88916015625 | 17.5 |
| S1 | 2156 | 26.6 | 75.7 | 38.0 | 57 | leased=7,queued=989 | 4.23876953125 | 17.4 |
| S1 | 2656 | 56.1 | 76.8 | 79.9 | 62 | leased=7,queued=1987 | 4.23193359375 | 17.4 |
| S1 | 3156 | 88.9 | 80.9 | 126.8 | 70 | leased=20,queued=2965 | 6.23095703125 | 17.4 |
| S1 | 3656 | 121.2 | 83.3 | 175.3 | 75 | leased=20,queued=3968 | 6.45166015625 | 17.4 |
| S1 | 4156 | 153.5 | 90.2 | 225.3 | 82 | leased=20,queued=4966 | 6.26611328125 | 17.4 |
| S1 | 4656 | 188.0 | 96.3 | 281.4 | 87 | leased=20,queued=5965 | 6.6376953125 | 17.4 |
| S1 | 5156 | 224.7 | 102.4 | 342.8 | 94 | leased=20,queued=6965 | 7.52783203125 | 17.3 |
| S1 | 5656 | 263.7 | 109.0 | 407.8 | 100 | leased=39,queued=7932 | 7.93310546875 | 17.3 |
| S1 | 6864 | 39.9 | 174.9 | 66.3 | 174 | leased=21,queued=977 | 4.4013671875 | 17.2 |
| S1 | 7364 | 82.6 | 178.2 | 135.3 | 180 | leased=21,queued=1978 | 5.623046875 | 17.2 |
| S1 | 7864 | 127.4 | 182.0 | 210.6 | 185 | leased=21,queued=2976 | 5.578125 | 17.2 |

### Read and mixed levels
| session | records | workload | clients | ok/s | p50 s | p95 s | p99 s | errors | srv CPU % | threads >10% | RSS MB | load |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| S1 | 1000 | search | 8 | 395.25 | 0.019 | 0.0282 | 0.0646 | - | 126.5 | 4/5 | 137.0 | 1.6 |
| S1 | 1000 | search | 64 | 519.6 | 0.1196 | 0.1811 | 0.2158 | - | 133.6 | 4/5 | 132.7 | 3.5 |
| S1 | 1000 | open | 8 | 454.99 | 0.0162 | 0.0235 | 0.0543 | {"open:4xx:404":192} | 145.1 | 4/8 | 132.8 | 5.9 |
| S1 | 1000 | open | 64 | 560.77 | 0.1099 | 0.1617 | 0.1934 | {"open:4xx:404":236} | 151.2 | 4/13 | 132.9 | 6.3 |
| S1 | 1000 | ask | 8 | 15.55 | 0.5005 | 0.7306 | 0.8341 | - | 166.2 | 4/13 | 134.7 | 7.3 |
| S1 | 1000 | ask | 64 | 19.95 | 3.1805 | 5.0128 | 5.8019 | - | 194.5 | 4/13 | 135.9 | 7.2 |
| S1 | 6006 | search | 8 | 116.14 | 0.0724 | 0.1017 | 0.1372 | - | 128.4 | 4/5 | 454.8 | 1.3 |
| S1 | 6006 | search | 64 | 171.59 | 0.3853 | 0.563 | 0.615 | - | 143.3 | 4/5 | 456.2 | 3.6 |
| S1 | 6006 | open | 8 | 388.9 | 0.0172 | 0.0482 | 0.0753 | {"open:4xx:404":418} | 134.9 | 4/9 | 456.4 | 5.9 |
| S1 | 6006 | open | 64 | 485.55 | 0.1118 | 0.2669 | 0.474 | {"open:4xx:404":549} | 148.4 | 4/11 | 456.6 | 5.9 |
| S1 | 6006 | ask | 8 | 4.65 | 1.7239 | 2.0871 | 2.4889 | - | 114.4 | 4/11 | 460.3 | 6.6 |
| S1 | 6006 | ask | 64 | 5.3 | 12.0169 | 14.1153 | 14.275 | - | 119.1 | 4/11 | 462.7 | 7.3 |
| S1 | 7999 | search | 8 | 113.55 | 0.0721 | 0.1043 | 0.1348 | - | 118.2 | 4/5 | 769.8 | 1.2 |
| S1 | 7999 | search | 64 | 171.86 | 0.3694 | 0.5619 | 0.597 | - | 140.3 | 4/5 | 769.8 | 3.4 |
| S1 | 7999 | open | 8 | 345.89 | 0.0188 | 0.062 | 0.0912 | {"open:4xx:404":356} | 130.2 | 4/9 | 770.0 | 5.4 |
| S1 | 7999 | open | 64 | 477.53 | 0.1089 | 0.2876 | 0.57 | {"open:4xx:404":537} | 147.2 | 4/10 | 770.0 | 6.7 |
| S1 | 7999 | ask | 8 | 4.6 | 1.7663 | 2.1832 | 2.331 | - | 103.1 | 4/10 | 773.6 | 8.1 |
| S1 | 7999 | ask | 64 | 4.1 | 12.7673 | 17.0126 | 17.4558 | - | 99.7 | 4/10 | 777.4 | 8.0 |

### Restarts

### Guards and other events
- S1: {"event": "snapshot", "seed": 998, "rss_mb": 209.6, "loadavg": 1.81787109375, "free_gb": 17.5, "cpu_s": 108.8, "jobs": null, "db_mb": 37, "relations_mb": {"node_text(partitions)": 15.1, "commits": 4.0, "node_versions": 3.8, "usage_events": 3.2, "edge_versions": 1.9, "jobs": 0.8, "sessions": 0.1, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 5001, "node_versions": 11543, "edge_versions": 5119, "node_text": 11543, "jobs": 0}, "rss2_mb": null, "t": "05:48:54"}
- S1: {"event": "end", "rss_mb": 209.6, "data_mb": 8, "t": "05:48:54"}
- S1: {"event": "snapshot", "seed": 6005, "rss_mb": 1075.4, "loadavg": 1.9296875, "free_gb": 17.3, "cpu_s": 1594.8, "jobs": null, "db_mb": 157, "relations_mb": {"node_text(partitions)": 77.3, "commits": 21.2, "node_versions": 21.1, "usage_events": 17.7, "edge_versions": 11.1, "jobs": 0.6, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 28066, "node_versions": 65608, "edge_versions": 30211, "node_text": 65608, "jobs": 0}, "rss2_mb": null, "t": "06:44:47"}
- S1: {"event": "end", "rss_mb": 1075.4, "data_mb": 55, "t": "06:44:47"}
- S1: {"event": "snapshot", "seed": 7998, "rss_mb": 1341.6, "loadavg": 1.9404296875, "free_gb": 17.2, "cpu_s": 990.4, "jobs": null, "db_mb": 212, "relations_mb": {"node_text(partitions)": 108.0, "node_versions": 28.4, "commits": 28.3, "usage_events": 23.1, "edge_versions": 14.8, "jobs": 1.4, "sessions": 0.3, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 37324, "node_versions": 87359, "edge_versions": 40243, "node_text": 87359, "jobs": 0}, "rss2_mb": null, "t": "07:26:01"}
- S1: {"event": "end", "rss_mb": 1341.6, "data_mb": 83, "t": "07:26:01"}
- S1: {"event": "snapshot", "seed": 1000, "rss_mb": 46.2, "loadavg": 1.61767578125, "free_gb": 17.5, "cpu_s": 1.0, "jobs": "queued=1", "db_mb": 37, "relations_mb": {"node_text(partitions)": 15.1, "commits": 4.0, "node_versions": 3.8, "usage_events": 3.2, "edge_versions": 1.9, "jobs": 0.8, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 5001, "node_versions": 11543, "edge_versions": 5119, "node_text": 11543, "jobs": 1}, "rss2_mb": null, "t": "05:49:04"}
- S1: {"event": "snapshot", "seed": 1000, "rss_mb": 135.9, "loadavg": 6.88671875, "free_gb": 17.5, "cpu_s": 235.5, "jobs": null, "db_mb": 38, "relations_mb": {"node_text(partitions)": 15.1, "commits": 4.0, "usage_events": 3.9, "node_versions": 3.8, "edge_versions": 1.9, "jobs": 0.3, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 5001, "node_versions": 11543, "edge_versions": 5119, "node_text": 11543, "jobs": 0}, "rss2_mb": null, "t": "05:51:38"}
- S1: {"event": "snapshot", "seed": 1000, "rss_mb": 323.5, "loadavg": 3.49609375, "free_gb": 17.5, "cpu_s": 402.4, "jobs": null, "db_mb": 52, "relations_mb": {"node_text(partitions)": 21.5, "commits": 6.4, "node_versions": 6.2, "usage_events": 5.5, "edge_versions": 3.1, "jobs": 0.4, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 8258, "node_versions": 18837, "edge_versions": 8460, "node_text": 18837, "jobs": 0}, "rss2_mb": null, "t": "05:55:49"}
- S1: {"event": "end", "rss_mb": 323.5, "data_mb": 26, "t": "05:55:49"}
- S1: {"event": "snapshot", "seed": 6006, "rss_mb": 122.9, "loadavg": 1.35009765625, "free_gb": 17.3, "cpu_s": 2.3, "jobs": "queued=1", "db_mb": 158, "relations_mb": {"node_text(partitions)": 77.3, "commits": 21.2, "node_versions": 21.1, "usage_events": 17.7, "edge_versions": 11.1, "jobs": 0.6, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 28066, "node_versions": 65608, "edge_versions": 30211, "node_text": 65608, "jobs": 1}, "rss2_mb": null, "t": "06:45:12"}
- S1: {"event": "snapshot", "seed": 6006, "rss_mb": 462.7, "loadavg": 8.7919921875, "free_gb": 17.3, "cpu_s": 205.8, "jobs": null, "db_mb": 158, "relations_mb": {"node_text(partitions)": 77.3, "commits": 21.2, "node_versions": 21.1, "usage_events": 18.0, "edge_versions": 11.1, "jobs": 0.6, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 28066, "node_versions": 65608, "edge_versions": 30211, "node_text": 65608, "jobs": 0}, "rss2_mb": null, "t": "06:47:51"}
- S1: {"event": "snapshot", "seed": 6006, "rss_mb": 1067.8, "loadavg": 2.59375, "free_gb": 17.2, "cpu_s": 444.5, "jobs": null, "db_mb": 168, "relations_mb": {"node_text(partitions)": 82.9, "commits": 22.7, "node_versions": 22.6, "usage_events": 18.9, "edge_versions": 11.8, "jobs": 0.7, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 29860, "node_versions": 69769, "edge_versions": 32067, "node_text": 69769, "jobs": 0}, "rss2_mb": null, "t": "06:54:22"}
- S1: {"event": "end", "rss_mb": 1067.8, "data_mb": 71, "t": "06:54:22"}
- S1: {"event": "snapshot", "seed": 7999, "rss_mb": 152.6, "loadavg": 1.22802734375, "free_gb": 17.2, "cpu_s": 3.4, "jobs": "queued=1", "db_mb": 212, "relations_mb": {"node_text(partitions)": 108.0, "node_versions": 28.4, "commits": 28.3, "usage_events": 23.1, "edge_versions": 14.8, "jobs": 1.4, "sessions": 0.3, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 37324, "node_versions": 87359, "edge_versions": 40243, "node_text": 87359, "jobs": 1}, "rss2_mb": null, "t": "07:26:46"}
- S1: {"event": "snapshot", "seed": 7999, "rss_mb": 777.4, "loadavg": 9.48388671875, "free_gb": 17.2, "cpu_s": 194.7, "jobs": null, "db_mb": 213, "relations_mb": {"node_text(partitions)": 108.0, "node_versions": 28.4, "commits": 28.3, "usage_events": 23.2, "edge_versions": 14.8, "jobs": 1.4, "sessions": 0.3, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 37324, "node_versions": 87359, "edge_versions": 40243, "node_text": 87359, "jobs": 0}, "rss2_mb": null, "t": "07:29:26"}
- S1: {"event": "snapshot", "seed": 7999, "rss_mb": 1385.3, "loadavg": 2.08154296875, "free_gb": 17.2, "cpu_s": 443.7, "jobs": null, "db_mb": 220, "relations_mb": {"node_text(partitions)": 112.9, "node_versions": 29.5, "commits": 29.4, "usage_events": 24.0, "edge_versions": 15.2, "jobs": 0.8, "sessions": 0.3, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 38747, "node_versions": 90688, "edge_versions": 41712, "node_text": 90688, "jobs": 0}, "rss2_mb": null, "t": "07:38:08"}
- S1: {"event": "snapshot", "seed": 7999, "rss_mb": 1442.0, "loadavg": 1.615234375, "free_gb": 17.2, "cpu_s": 615.3, "jobs": null, "db_mb": 227, "relations_mb": {"node_text(partitions)": 116.5, "node_versions": 30.4, "commits": 30.2, "usage_events": 24.5, "edge_versions": 15.7, "jobs": 0.6, "sessions": 0.3, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 39844, "node_versions": 93263, "edge_versions": 42894, "node_text": 93263, "jobs": 0}, "rss2_mb": null, "t": "07:43:41"}
- S1: {"event": "end", "rss_mb": 1442.0, "data_mb": 97, "t": "07:43:41"}

### Second server rows (cpu seconds used during the level by each process)

### Branch operations (ontology proposal, branch list, diff, merge; seconds)
| session | records | round | propose | list branches | diff | merge | statuses (propose/list/diff/merge) |
|---|---|---|---|---|---|---|---|
| S1 | 1000 | 1 | 0.06 | 0.0 | 0.27 | 0.02 | 201/200/200/200 |
| S1 | 1000 | 2 | 0.01 | 0.0 | 0.24 | 0.02 | 201/200/200/200 |
| S1 | 6006 | 1 | 0.22 | 0.0 | 1.53 | 0.08 | 201/200/200/200 |
| S1 | 6006 | 2 | 0.01 | 0.0 | 1.42 | 0.13 | 201/200/200/200 |
| S1 | 7999 | 1 | 0.25 | 0.01 | 2.02 | 0.16 | 201/200/200/200 |
| S1 | 7999 | 2 | 0.02 | 0.01 | 2.06 | 0.12 | 201/200/200/200 |

### SQL probes (the store's own queries, EXPLAIN ANALYZE at the size reached)

S1 at 1000 records:
- types: 0.04 s wall; Pack|2108 | Claim|1996 | CaptureProposal|1996 | Thread|1425 | IngestMarker|998 | Source|998 | Turn|998 | ThreadSummary|375 | Scope|311 | Company|205 | Person|129 | Role|3 | 
- search_selective (one item word): 0.041 s wall; Planning Time: 1.385 ms; Execution Time: 0.887 ms
- search_broad (marker, recorded, team): 0.087 s wall; Planning Time: 1.626 ms; Execution Time: 53.947 ms
- whole type: count of live Claim nodes, newest versions: 0.041 s wall; 998 | 
- whole type with props, Source (loaded by every write transaction, graph/src/tx.rs 79): rows, bytes: 0.034 s wall; 998|372071 | 
- whole type with props, Scope (every write and read, `scopes_at`): rows, bytes: 0.029 s wall; 311|30370 | 
- all nodes (what diff and merge load): count: 0.069 s wall; 6138 | 

S1 at 6006 records:
- types: 0.036 s wall; CaptureProposal|12064 | Claim|12012 | Pack|11522 | Thread|8700 | Turn|6058 | IngestMarker|6006 | Source|6006 | ThreadSummary|2276 | Scope|625 | Company|206 | Person|129 | Role|3 | 
- search_selective (one item word): 0.026 s wall; Planning Time: 0.937 ms; Execution Time: 1.474 ms
- search_broad (marker, recorded, team): 0.338 s wall; Planning Time: 0.916 ms; Execution Time: 311.561 ms
- whole type: count of live Claim nodes, newest versions: 0.086 s wall; 6006 | 
- whole type with props, Source (loaded by every write transaction, graph/src/tx.rs 79): rows, bytes: 0.062 s wall; 6006|2243731 | 
- whole type with props, Scope (every write and read, `scopes_at`): rows, bytes: 0.044 s wall; 625|67108 | 
- all nodes (what diff and merge load): count: 0.514 s wall; 32157 | 

S1 at 7999 records:
- types: 0.068 s wall; CaptureProposal|16117 | Claim|15998 | Pack|15294 | Thread|11677 | Turn|8118 | IngestMarker|7999 | Source|7999 | ThreadSummary|3022 | Scope|796 | Company|206 | Person|129 | Role|3 | 
- search_selective (one item word): 0.04 s wall; Planning Time: 1.579 ms; Execution Time: 5.255 ms
- search_broad (marker, recorded, team): 0.376 s wall; Planning Time: 1.102 ms; Execution Time: 338.294 ms
- whole type: count of live Claim nodes, newest versions: 0.091 s wall; 7999 | 
- whole type with props, Source (loaded by every write transaction, graph/src/tx.rs 79): rows, bytes: 0.123 s wall; 7999|2987588 | 
- whole type with props, Scope (every write and read, `scopes_at`): rows, bytes: 0.036 s wall; 796|87115 | 
- all nodes (what diff and merge load): count: 0.406 s wall; 42692 | 

### Database size at snapshots (MB; relations are table + TOAST + indexes)
- S1 at 998: database 37 MB, RSS 209.6 MB, free 17.5 GB, rows {'commits': 5001, 'node_versions': 11543, 'edge_versions': 5119, 'node_text': 11543, 'jobs': 0}, relations {'node_text(partitions)': 15.1, 'commits': 4.0, 'node_versions': 3.8, 'usage_events': 3.2, 'edge_versions': 1.9, 'jobs': 0.8, 'sessions': 0.1, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 6005: database 157 MB, RSS 1075.4 MB, free 17.3 GB, rows {'commits': 28066, 'node_versions': 65608, 'edge_versions': 30211, 'node_text': 65608, 'jobs': 0}, relations {'node_text(partitions)': 77.3, 'commits': 21.2, 'node_versions': 21.1, 'usage_events': 17.7, 'edge_versions': 11.1, 'jobs': 0.6, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 7998: database 212 MB, RSS 1341.6 MB, free 17.2 GB, rows {'commits': 37324, 'node_versions': 87359, 'edge_versions': 40243, 'node_text': 87359, 'jobs': 0}, relations {'node_text(partitions)': 108.0, 'node_versions': 28.4, 'commits': 28.3, 'usage_events': 23.1, 'edge_versions': 14.8, 'jobs': 1.4, 'sessions': 0.3, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 1000: database 37 MB, RSS 46.2 MB, free 17.5 GB, rows {'commits': 5001, 'node_versions': 11543, 'edge_versions': 5119, 'node_text': 11543, 'jobs': 1}, relations {'node_text(partitions)': 15.1, 'commits': 4.0, 'node_versions': 3.8, 'usage_events': 3.2, 'edge_versions': 1.9, 'jobs': 0.8, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 1000: database 38 MB, RSS 135.9 MB, free 17.5 GB, rows {'commits': 5001, 'node_versions': 11543, 'edge_versions': 5119, 'node_text': 11543, 'jobs': 0}, relations {'node_text(partitions)': 15.1, 'commits': 4.0, 'usage_events': 3.9, 'node_versions': 3.8, 'edge_versions': 1.9, 'jobs': 0.3, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 1000: database 52 MB, RSS 323.5 MB, free 17.5 GB, rows {'commits': 8258, 'node_versions': 18837, 'edge_versions': 8460, 'node_text': 18837, 'jobs': 0}, relations {'node_text(partitions)': 21.5, 'commits': 6.4, 'node_versions': 6.2, 'usage_events': 5.5, 'edge_versions': 3.1, 'jobs': 0.4, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 6006: database 158 MB, RSS 122.9 MB, free 17.3 GB, rows {'commits': 28066, 'node_versions': 65608, 'edge_versions': 30211, 'node_text': 65608, 'jobs': 1}, relations {'node_text(partitions)': 77.3, 'commits': 21.2, 'node_versions': 21.1, 'usage_events': 17.7, 'edge_versions': 11.1, 'jobs': 0.6, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 6006: database 158 MB, RSS 462.7 MB, free 17.3 GB, rows {'commits': 28066, 'node_versions': 65608, 'edge_versions': 30211, 'node_text': 65608, 'jobs': 0}, relations {'node_text(partitions)': 77.3, 'commits': 21.2, 'node_versions': 21.1, 'usage_events': 18.0, 'edge_versions': 11.1, 'jobs': 0.6, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 6006: database 168 MB, RSS 1067.8 MB, free 17.2 GB, rows {'commits': 29860, 'node_versions': 69769, 'edge_versions': 32067, 'node_text': 69769, 'jobs': 0}, relations {'node_text(partitions)': 82.9, 'commits': 22.7, 'node_versions': 22.6, 'usage_events': 18.9, 'edge_versions': 11.8, 'jobs': 0.7, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 7999: database 212 MB, RSS 152.6 MB, free 17.2 GB, rows {'commits': 37324, 'node_versions': 87359, 'edge_versions': 40243, 'node_text': 87359, 'jobs': 1}, relations {'node_text(partitions)': 108.0, 'node_versions': 28.4, 'commits': 28.3, 'usage_events': 23.1, 'edge_versions': 14.8, 'jobs': 1.4, 'sessions': 0.3, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 7999: database 213 MB, RSS 777.4 MB, free 17.2 GB, rows {'commits': 37324, 'node_versions': 87359, 'edge_versions': 40243, 'node_text': 87359, 'jobs': 0}, relations {'node_text(partitions)': 108.0, 'node_versions': 28.4, 'commits': 28.3, 'usage_events': 23.2, 'edge_versions': 14.8, 'jobs': 1.4, 'sessions': 0.3, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 7999: database 220 MB, RSS 1385.3 MB, free 17.2 GB, rows {'commits': 38747, 'node_versions': 90688, 'edge_versions': 41712, 'node_text': 90688, 'jobs': 0}, relations {'node_text(partitions)': 112.9, 'node_versions': 29.5, 'commits': 29.4, 'usage_events': 24.0, 'edge_versions': 15.2, 'jobs': 0.8, 'sessions': 0.3, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 7999: database 227 MB, RSS 1442.0 MB, free 17.2 GB, rows {'commits': 39844, 'node_versions': 93263, 'edge_versions': 42894, 'node_text': 93263, 'jobs': 0}, relations {'node_text(partitions)': 116.5, 'node_versions': 30.4, 'commits': 30.2, 'usage_events': 24.5, 'edge_versions': 15.7, 'jobs': 0.6, 'sessions': 0.3, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}

### Privacy read-back (every verify of every row: acknowledged writes read back as their author or admin, as a second person, broad searches by five people)
- read-backs: 13, acknowledged writes read back: 8503, leaks: 0, missing: 0
