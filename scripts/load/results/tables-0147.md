### Seeding by chat saves (8 writers)

| segment | saves | writing s | saves per s | queued when writing stopped | drain s | jobs per s while draining | missing | leaks | database MB |
|---|---|---|---|---|---|---|---|---|---|
| 10000 | 2047 | 73.8 | 27.7 | 3982 | 286 | 13.9 | 0 | 0 | 276 |
| 2500 | 166 | 15.2 | 10.9 | 0 | 4 | 0.0 | 0 | 0 | 73 |
| 6000 | 2198 | 108.8 | 20.2 | 3969 | 185 | 21.5 | 0 | 0 | 166 |

### 0147-measure-1000.jsonl: 1084 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 3.72 (149) | 0.2172 | 0.2619 / 0.3447 | ['chat:stored'] | 0 (0) | - | 0.3 / 1.0 (37, 0) | 1123 | 2.3 | 0 / 0 |
| 8 | 31.05 (621) | 0.0283 | 0.1362 / 0.6126 | ['chat:accepted'] | 42 (1406) | 33.3 | 25.0 / 26.9 (60, 0) | 368 | 1.5 | 0 / 0 |
| 64 | 19.35 (387) | 0.1904 | 1.9853 / 4.4763 | ['chat:accepted'] | 24 (730) | 30.9 | 22.7 / 24.0 (60, 0) | 904 | 1.2 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 485.51 | 0.0156 / 0.0235 | 35 | 142.2 | 148.3 | 2.9 |
| search 64 | 698.86 | 0.0899 / 0.1204 | 34 | 167.9 | 149.7 | 4.8 |
| open 8 | 579.85 | 0.0128 / 0.0185 | 32 | 145.8 | 149.8 | 6.0 |
| open 64 | 628.7 | 0.0975 / 0.1366 | 32 | 164.4 | 149.8 | 6.8 |
| ask 8 | 50.05 | 0.1585 / 0.1966 | 282 | 131.0 | 186.3 | 7.3 |
| ask 64 | 56.4 | 1.1385 / 1.4174 | 284 | 149.6 | 195.8 | 5.2 |

branch ops (diff s, merge s): 0.22 / 0.02, 0.22 / 0.02

### 0147-measure-2500.jsonl: 2500 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 2.7 (108) | 0.3139 | 0.3604 / 0.4456 | ['chat:stored'] | 0 (0) | - | 0.6 / 1.0 (27, 0) | 1138 | 2.4 | 0 / 0 |
| 8 | 36.15 (723) | 0.0254 | 0.1185 / 0.5633 | ['chat:accepted'] | 64 (1645) | 25.7 | 30.6 / 35.7 (61, 0) | 359 | 1.2 | 0 / 0 |
| 64 | 18.05 (361) | 0.1907 | 1.8207 / 4.942 | ['chat:accepted'] | 30 (672) | 22.6 | 25.3 / 29.5 (60, 0) | 907 | 1.4 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 339.81 | 0.0216 / 0.0459 | 59 | 144.2 | 280.2 | 2.8 |
| search 64 | 428.26 | 0.1416 / 0.2161 | 60 | 165.8 | 281.3 | 5.0 |
| open 8 | 570.58 | 0.0123 / 0.0217 | 33 | 141.2 | 281.4 | 6.3 |
| open 64 | 625.13 | 0.0931 / 0.1597 | 33 | 160.5 | 282.3 | 7.1 |
| ask 8 | 33.45 | 0.2377 / 0.2973 | 377 | 128.2 | 283.5 | 7.3 |
| ask 64 | 44.8 | 1.4367 / 1.8155 | 377 | 147.7 | 285.3 | 5.1 |

branch ops (diff s, merge s): 0.45 / 0.03, 0.54 / 0.04

### 0147-measure-6000.jsonl: 6000 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 1.65 (66) | 0.5602 | 0.6063 / 0.6921 | ['chat:stored'] | 0 (0) | - | 0.6 / 1.1 (16, 0) | 1217 | 2.4 | 0 / 0 |
| 8 | 34.15 (683) | 0.0274 | 0.1241 / 0.6394 | ['chat:accepted'] | 81 (1555) | 19.2 | 32.6 / 41.9 (60, 0) | 370 | 1.2 | 0 / 0 |
| 64 | 17.35 (347) | 0.2418 | 2.1587 / 5.0223 | ['chat:accepted'] | 39 (656) | 16.8 | 27.0 / 32.4 (60, 0) | 900 | 1.0 | 0 / 0 |
| 8 | 27.4 (685) | 0.0324 | 0.1602 / 0.5867 | ['chat:accepted'] | 100 (1500) | 15.0 | 39.2 / 50.0 (60, 0) | 339 | 3.3 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 152.9 | 0.0573 / 0.0739 | 113 | 151.8 | 471.6 | 2.1 |
| search 64 | 188.51 | 0.3804 / 0.4751 | 113 | 172.2 | 471.9 | 3.4 |
| open 8 | 475.21 | 0.0142 / 0.0393 | 36 | 135.3 | 472.0 | 5.2 |
| open 64 | 665.45 | 0.0836 / 0.1598 | 35 | 161.6 | 472.0 | 6.3 |
| ask 8 | 25.35 | 0.3153 / 0.3682 | 559 | 130.9 | 473.2 | 6.7 |
| ask 64 | 30.9 | 2.0507 / 2.3927 | 584 | 143.3 | 473.5 | 4.7 |
| ask 8 | 23.32 | 0.3297 / 0.4704 | 587 | 129.4 | 964.4 | 2.1 |

branch ops (diff s, merge s): 1.31 / 0.1, 1.32 / 0.1

### 0147-measure-10000.jsonl: 10000 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 1.13 (45) | 0.852 | 0.9154 / 0.9755 | ['chat:stored'] | 0 (1) | - | 0.5 / 1.0 (11, 0) | 1238 | 2.1 | 0 / 0 |
| 8 | 27.1 (542) | 0.0351 | 0.1671 / 0.7426 | ['chat:accepted'] | 92 (1243) | 13.4 | 38.8 / 52.4 (60, 0) | 362 | 0.9 | 0 / 0 |
| 64 | 19.65 (393) | 0.18 | 1.7265 / 3.9454 | ['chat:accepted'] | 67 (748) | 11.2 | 36.0 / 48.9 (60, 0) | 910 | 1.3 | 0 / 0 |
| 8 | 32.16 (804) | 0.0281 | 0.1336 / 0.6222 | ['chat:accepted'] | 152 (1770) | 11.6 | 48.3 / 66.2 (60, 16) | 370 | 2.6 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 168.24 | 0.051 / 0.0673 | 114 | 146.8 | 615.4 | 2.1 |
| search 64 | 224.31 | 0.3121 / 0.4092 | 111 | 178.2 | 617.0 | 3.8 |
| open 8 | 414.6 | 0.0154 / 0.0592 | 38 | 136.6 | 617.0 | 5.9 |
| open 64 | 612.71 | 0.0836 / 0.1814 | 38 | 157.8 | 617.6 | 6.3 |
| ask 8 | 21.2 | 0.3733 / 0.4398 | 567 | 127.8 | 619.0 | 7.7 |
| ask 64 | 27.45 | 2.2404 / 2.7671 | 574 | 149.6 | 623.9 | 4.6 |
| ask 8 | 22.84 | 0.3372 / 0.554 | 572 | 129.1 | 1122.9 | 1.5 |

branch ops (diff s, merge s): 1.94 / 0.13, 1.88 / 0.12
