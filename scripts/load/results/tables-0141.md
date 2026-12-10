### Seeding by chat saves (8 writers)

| segment | saves | writing s | saves per s | queued when writing stopped | drain s | jobs per s while draining | missing | leaks | database MB |
|---|---|---|---|---|---|---|---|---|---|
| 10000 | 2856 | 198.1 | 14.4 | 4970 | 881 | 5.6 | 0 | 0 | 275 |
| 2500 | 125 | 18.8 | 6.7 | 0 | 5 | 0.0 | 0 | 0 | 74 |
| 6000 | 2269 | 162.8 | 13.9 | 3965 | 395 | 10.0 | 0 | 0 | 167 |

### 0141-measure-1000.jsonl: 1069 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 2.9 (116) | 0.2952 | 0.3395 / 0.4648 | ['chat:stored'] | 0 (0) | - | 0.7 / 1.1 (29, 0) | 1056 | 2.1 | 0 / 0 |
| 8 | 33.8 (676) | 0.0269 | 0.1277 / 0.5212 | ['chat:accepted'] | 86 (1529) | 17.8 | 36.4 / 44.2 (61, 0) | 370 | 0.8 | 0 / 0 |
| 64 | 20.65 (413) | 0.1391 | 1.6035 / 4.3097 | ['chat:accepted'] | 53 (776) | 14.8 | 30.3 / 40.0 (60, 0) | 955 | 0.7 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 459.91 | 0.0161 / 0.0269 | 35 | 123.3 | 119.5 | 2.5 |
| search 64 | 607.54 | 0.1005 / 0.1666 | 34 | 136.6 | 120.7 | 4.5 |
| open 8 | 545.71 | 0.0131 / 0.0199 | 32 | 135.8 | 120.7 | 5.2 |
| open 64 | 627.95 | 0.0951 / 0.1397 | 32 | 155.0 | 120.8 | 5.3 |
| ask 8 | 42.25 | 0.1849 / 0.2559 | 272 | 121.7 | 117.5 | 6.5 |
| ask 64 | 52.1 | 1.2165 / 1.5811 | 271 | 129.0 | 121.1 | 4.6 |

branch ops (diff s, merge s): 0.27 / 0.03, 0.25 / 0.03

### 0141-measure-2500.jsonl: 2500 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 2.08 (83) | 0.4397 | 0.4858 / 0.5826 | ['chat:stored'] | 0 (0) | - | 0.6 / 1.0 (20, 0) | 1072 | 2.2 | 0 / 0 |
| 8 | 34.35 (687) | 0.0257 | 0.122 / 0.5439 | ['chat:accepted'] | 119 (1554) | 13.1 | 39.9 / 50.2 (62, 1) | 369 | 0.8 | 0 / 0 |
| 64 | 18.1 (362) | 0.1866 | 2.1425 / 5.1252 | ['chat:accepted'] | 65 (676) | 10.4 | 34.6 / 50.9 (60, 0) | 929 | 0.7 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 271.17 | 0.0265 / 0.0612 | 58 | 129.1 | 270.3 | 1.9 |
| search 64 | 357.33 | 0.1653 / 0.3089 | 57 | 142.7 | 270.9 | 4.1 |
| open 8 | 483.43 | 0.0141 / 0.026 | 34 | 135.9 | 271.1 | 5.4 |
| open 64 | 634.32 | 0.0902 / 0.1634 | 34 | 153.9 | 271.1 | 6.2 |
| ask 8 | 30.2 | 0.2605 / 0.3527 | 373 | 111.1 | 272.0 | 6.7 |
| ask 64 | 38.2 | 1.6343 / 2.1064 | 379 | 128.9 | 275.5 | 4.7 |

branch ops (diff s, merge s): 0.5 / 0.04, 0.52 / 0.04

### 0141-measure-6000.jsonl: 5999 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 1.15 (46) | 0.8398 | 0.8735 / 1.0185 | ['chat:stored'] | 0 (0) | - | 0.8 / 1.0 (11, 0) | 1140 | 2.0 | 0 / 0 |
| 8 | 32.3 (646) | 0.0297 | 0.1479 / 0.5948 | ['chat:accepted'] | 189 (1485) | 7.9 | 47.2 / 71.2 (61, 16) | 368 | 1.3 | 0 / 0 |
| 64 | 17.45 (349) | 0.1752 | 1.835 / 7.2942 | ['chat:accepted'] | 94 (653) | 7.0 | 44.7 / 67.5 (60, 12) | 917 | 1.2 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 121.49 | 0.065 / 0.1091 | 116 | 122.7 | 589.9 | 2.2 |
| search 64 | 174.85 | 0.3957 / 0.5375 | 113 | 140.7 | 589.9 | 3.9 |
| open 8 | 425.16 | 0.0154 / 0.0419 | 35 | 129.7 | 590.1 | 7.2 |
| open 64 | 580.06 | 0.0947 / 0.1982 | 36 | 155.8 | 590.2 | 7.3 |
| ask 8 | 19.3 | 0.4088 / 0.5394 | 577 | 106.5 | 591.3 | 6.9 |
| ask 64 | 21.95 | 2.8596 / 3.8028 | 585 | 126.4 | 591.3 | 5.0 |

branch ops (diff s, merge s): 1.78 / 0.12, 1.38 / 0.09

### 0141-measure-10000.jsonl: 9999 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 0.75 (30) | 1.3072 | 1.353 / 1.5257 | ['chat:stored'] | 0 (1) | - | 0.8 / 1.0 (7, 0) | 1220 | 2.2 | 0 / 0 |
| 8 | 31.0 (620) | 0.0304 | 0.1433 / 0.5141 | ['chat:accepted'] | 312 (1400) | 4.5 | 106.6 / 144.6 (61, 37) | 314 | 0.9 | 0 / 0 |
| 64 | 18.5 (370) | 0.1964 | 1.8773 / 4.6372 | ['chat:accepted'] | 145 (693) | 4.8 | 62.3 / 101.6 (60, 32) | 908 | 0.9 | 0 / 0 |
| 8 | 29.6 (740) | 0.033 | 0.1649 / 0.62 | ['chat:accepted'] | 343 (1610) | 4.7 | 74.8 / 122.5 (60, 41) | 360 | 2.3 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 127.95 | 0.0636 / 0.0948 | 116 | 115.9 | 659.2 | 1.5 |
| search 64 | 165.86 | 0.4034 / 0.583 | 113 | 136.2 | 659.3 | 3.4 |
| open 8 | 321.7 | 0.019 / 0.0718 | 38 | 122.8 | 659.4 | 5.0 |
| open 64 | 469.0 | 0.1065 / 0.3763 | 38 | 150.6 | 659.4 | 5.8 |
| ask 8 | 16.85 | 0.4696 / 0.608 | 600 | 103.2 | 660.4 | 6.8 |
| ask 64 | 20.15 | 3.1667 / 4.0251 | 596 | 117.6 | 660.5 | 5.0 |
| ask 8 | 16.12 | 0.4694 / 0.7614 | 622 | 101.7 | 668.5 | 0.9 |

branch ops (diff s, merge s): 1.98 / 0.15, 1.94 / 0.14
