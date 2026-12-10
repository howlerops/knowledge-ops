### Seeding by chat saves (8 writers)

| segment | saves | writing s | saves per s | queued when writing stopped | drain s | jobs per s while draining | missing | leaks | database MB |
|---|---|---|---|---|---|---|---|---|---|
| 1000 | 427 | 87.9 | 4.9 | 0 | 5 | 0.0 | 0 | 0 | 34 |
| 2500 | 881 | 360.9 | 2.4 | 995 | 103 | 9.7 | 0 | 0 | 72 |
| 6000 | 3230 | 1109.6 | 2.9 | 5997 | 625 | 9.6 | 0 | 0 | 162 |
| 8000 | 1709 | 876.2 | 2.0 | 2952 | 456 | 6.5 | 0 | 0 | 216 |

### 0145-measure-1000.jsonl: 1000 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 1.63 (65) | 0.5305 | 0.6019 / 0.7617 | ['chat:stored'] | 0 (0) | - | 0.8 / 1.1 (16, 0) | 1133 | 2.0 | 0 / 0 |
| 8 | 5.25 (105) | 0.47 | 1.0358 / 3.8724 | ['chat:accepted'] | 13 (252) | 18.8 | 21.4 / 23.0 (30, 0) | 293 | 0.9 | 0 / 0 |
| 64 | 6.7 (134) | 2.5696 | 4.0724 / 10.7146 | ['chat:accepted'] | 16 (282) | 18.2 | 21.6 / 23.5 (32, 0) | 222 | 0.8 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 555.95 | 0.0133 / 0.0227 | 34 | 143.9 | 141.4 | 1.5 |
| search 64 | 695.64 | 0.0895 / 0.1281 | 33 | 162.9 | 141.8 | 2.8 |
| open 8 | 494.18 | 0.0145 / 0.0224 | 32 | 139.3 | 142.0 | 4.7 |
| open 64 | 673.42 | 0.0864 / 0.1403 | 32 | 159.1 | 142.0 | 5.9 |
| ask 8 | 45.75 | 0.17 / 0.2396 | 273 | 126.3 | 203.2 | 6.1 |
| ask 64 | 55.05 | 1.1151 / 1.5805 | 271 | 139.5 | 246.2 | 4.6 |

branch ops (diff s, merge s): 0.2 / 0.02, 0.2 / 0.02

### 0145-measure-2500.jsonl: 2499 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 1.1 (44) | 0.8626 | 0.9403 / 1.053 | ['chat:stored'] | 0 (0) | - | 0.8 / 1.0 (10, 0) | 1138 | 2.2 | 0 / 0 |
| 8 | 4.1 (82) | 1.0125 | 1.5066 / 2.7648 | ['chat:accepted'] | 14 (192) | 13.2 | 19.3 / 24.7 (21, 0) | 259 | 1.0 | 0 / 0 |
| 64 | 4.45 (89) | 1.4053 | 2.7889 / 16.1407 | ['chat:accepted'] | 13 (186) | 13.9 | 23.8 / 25.5 (21, 0) | 188 | 0.5 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 321.71 | 0.0219 / 0.0528 | 60 | 148.4 | 292.3 | 1.7 |
| search 64 | 345.16 | 0.17 / 0.3736 | 59 | 168.6 | 292.4 | 4.3 |
| open 8 | 462.97 | 0.0153 / 0.0282 | 34 | 138.4 | 292.4 | 5.9 |
| open 64 | 635.28 | 0.0914 / 0.1584 | 33 | 157.2 | 292.5 | 5.9 |
| ask 8 | 32.45 | 0.2425 / 0.3205 | 369 | 126.2 | 293.9 | 6.3 |
| ask 64 | 40.85 | 1.5486 / 2.1258 | 371 | 137.2 | 294.2 | 4.5 |

branch ops (diff s, merge s): 0.49 / 0.04, 0.44 / 0.04

### 0145-measure-6000.jsonl: 5999 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 0.52 (21) | 1.8065 | 1.8648 / 1.9767 | ['chat:stored'] | 0 (0) | - | 1.8 / 1.9 (5, 0) | 1238 | 2.2 | 0 / 0 |
| 8 | 2.95 (59) | 2.1319 | 2.4013 / 4.7325 | ['chat:accepted'] | 15 (128) | 8.3 | 19.8 / 24.0 (14, 0) | 229 | 0.9 | 0 / 0 |
| 64 | 4.2 (84) | 1.1879 | 2.324 / 13.8591 | ['chat:accepted'] | 20 (162) | 8.3 | 25.4 / 30.6 (20, 0) | 224 | 0.6 | 0 / 0 |
| 8 | 2.36 (59) | 0.1924 | 2.7347 / 5.6299 | ['chat:accepted'] | 16 (130) | 7.9 | 23.9 / 30.5 (14, 0) | 246 | 2.1 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 172.4 | 0.0482 / 0.0686 | 110 | 149.5 | 379.6 | 3.2 |
| search 64 | 229.56 | 0.3063 / 0.4078 | 106 | 176.4 | 379.8 | 4.8 |
| open 8 | 461.51 | 0.0144 / 0.038 | 35 | 129.0 | 379.9 | 5.5 |
| open 64 | 554.33 | 0.0969 / 0.2105 | 36 | 156.5 | 379.9 | 5.8 |
| ask 8 | 26.2 | 0.2995 / 0.3936 | 531 | 119.9 | 381.1 | 6.8 |
| ask 64 | 30.95 | 2.0588 / 2.6889 | 537 | 143.5 | 384.4 | 5.0 |
| ask 8 | 22.04 | 0.3491 / 0.5249 | 542 | 126.1 | 1325.5 | 0.7 |

branch ops (diff s, merge s): 1.16 / 0.08, 1.14 / 0.08
