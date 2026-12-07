### Seeding by chat saves (8 writers)

| segment | saves | writing s | saves per s | queued when writing stopped | drain s | jobs per s while draining | missing | leaks | database MB |
|---|---|---|---|---|---|---|---|---|---|
| 1000 | 701 | 83.2 | 8.4 | 990 | 6 | 170.7 | 0 | 0 | 36 |
| 10000 | 2923 | 178.3 | 16.4 | 4966 | 1633 | 3.0 | 0 | 0 | 264 |
| 2500 | 1500 | 149.4 | 10.0 | 1960 | 232 | 8.5 | 0 | 0 | 102 |
| 6000 | 1325 | 120.3 | 11.0 | 1983 | 422 | 4.7 | 0 | 0 | 163 |

### 0135-measure-1000.jsonl: 1000 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 2.7 (108) | 0.3192 | 0.3554 / 0.4766 | ['chat:stored'] | 0 (0) | - | 0.6 / 1.0 (27, 0) | 1062 | 2.2 | 0 / 0 |
| 8 | 29.7 (594) | 0.028 | 0.1432 / 0.6765 | ['chat:accepted'] | 101 (1355) | 13.4 | 38.4 / 49.6 (61, 1) | 437 | 0.8 | 0 / 0 |
| 64 | 16.5 (330) | 0.12 | 2.0583 / 4.3085 | ['chat:accepted'] | 62 (634) | 10.2 | 36.4 / 49.4 (60, 0) | 1232 | 0.8 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 413.29 | 0.0175 / 0.0316 | 34 | 121.1 | 135.1 | 1.5 |
| search 64 | 532.87 | 0.1148 / 0.1916 | 34 | 139.2 | 135.1 | 3.6 |
| open 8 | 478.89 | 0.0149 / 0.0245 | 31 | 143.9 | 135.1 | 4.9 |
| open 64 | 635.05 | 0.0939 / 0.1525 | 31 | 157.2 | 135.2 | 5.9 |
| ask 8 | 19.85 | 0.3966 / 0.608 | 383 | 174.9 | 113.6 | 8.0 |
| ask 64 | 20.85 | 2.9682 / 5.0033 | 394 | 199.9 | 114.9 | 5.9 |

branch ops (diff s, merge s): 0.28 / 0.03, 0.22 / 0.02

### 0135-measure-2500.jsonl: 3625 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 1.22 (49) | 0.7791 | 0.8206 / 0.9625 | ['chat:stored'] | 0 (0) | - | 0.5 / 0.8 (12, 0) | 1132 | 2.6 | 0 / 0 |
| 8 | 29.1 (582) | 0.0285 | 0.1516 / 0.6847 | ['chat:accepted'] | 207 (1358) | 6.6 | 60.9 / 86.3 (61, 32) | 444 | 0.9 | 0 / 0 |
| 64 | 15.7 (314) | 0.1334 | 2.3076 / 4.2905 | ['chat:accepted'] | 106 (623) | 5.9 | 51.8 / 80.6 (60, 21) | 1199 | 0.8 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 190.0 | 0.0362 / 0.0777 | 81 | 119.7 | 226.1 | 1.5 |
| search 64 | 255.1 | 0.2232 / 0.4783 | 79 | 137.8 | 226.6 | 4.1 |
| open 8 | 441.54 | 0.0156 / 0.033 | 35 | 131.7 | 226.7 | 5.8 |
| open 64 | 578.2 | 0.0972 / 0.1901 | 34 | 155.8 | 226.9 | 6.6 |
| ask 8 | 8.15 | 0.9546 / 1.3124 | 1035 | 130.2 | 229.4 | 6.9 |
| ask 64 | 8.66 | 7.25 / 10.6827 | 1130 | 142.2 | 233.5 | 4.5 |

branch ops (diff s, merge s): 0.71 / 0.07, 0.67 / 0.09

### 0135-measure-6000.jsonl: 5998 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 0.93 (37) | 1.0354 | 1.0894 / 1.2649 | ['chat:stored'] | 0 (0) | - | 0.9 / 1.0 (9, 0) | 1147 | 2.1 | 0 / 0 |
| 8 | 27.3 (546) | 0.0306 | 0.1626 / 0.6985 | ['chat:accepted'] | 270 (1266) | 4.7 | 73.5 / 110.7 (61, 36) | 427 | 0.9 | 0 / 0 |
| 64 | 20.2 (404) | 0.088 | 1.6886 / 3.274 | ['chat:accepted'] | 181 (768) | 4.2 | 66.6 / 115.1 (60, 33) | 1299 | 0.6 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 138.5 | 0.0546 / 0.0912 | 107 | 129.6 | 474.8 | 1.7 |
| search 64 | 210.5 | 0.2773 / 0.4907 | 107 | 145.5 | 446.8 | 4.1 |
| open 8 | 451.56 | 0.0147 / 0.0404 | 36 | 127.4 | 446.9 | 5.1 |
| open 64 | 540.12 | 0.0992 / 0.2088 | 35 | 152.3 | 447.1 | 6.2 |
| ask 8 | 5.5 | 1.4249 / 1.9527 | 1499 | 117.2 | 450.8 | 6.8 |
| ask 64 | 6.6 | 10.4227 / 12.8075 | 1480 | 122.2 | 454.5 | 4.2 |

branch ops (diff s, merge s): 1.45 / 0.1, 1.21 / 0.16

### 0135-measure-10000.jsonl: 9998 Source nodes (saves) when the row began

| writers | acked per s (n) | save p50 s | write_chat p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 0.58 (23) | 1.6732 | 1.7148 / 1.9355 | ['chat:stored'] | 0 (1) | - | 0.6 / 0.6 (5, 0) | 1209 | 2.2 | 0 / 0 |
| 8 | 28.4 (710) | 0.0312 | 0.178 / 0.6694 | ['chat:accepted'] | 523 (1553) | 3.0 | 104.6 / 180.2 (61, 47) | 416 | 0.8 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 144.26 | 0.0548 / 0.0874 | 109 | 119.2 | 594.9 | 2.4 |
| search 64 | 181.01 | 0.3271 / 0.5447 | 108 | 138.1 | 596.3 | 4.2 |
| open 8 | 404.8 | 0.0152 / 0.0597 | 38 | 120.1 | 596.4 | 7.3 |
| open 64 | 513.1 | 0.0977 / 0.347 | 39 | 152.5 | 597.0 | 6.8 |
| ask 8 | 4.55 | 1.6843 / 2.3646 | 1286 | 92.4 | 601.3 | 7.4 |
| ask 64 | 5.6 | 10.8176 / 17.4127 | 1244 | 94.3 | 608.3 | 4.5 |

branch ops (diff s, merge s): 2.26 / 0.17
