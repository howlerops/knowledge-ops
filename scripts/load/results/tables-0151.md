### Seeding by chat saves (8 writers)

| segment | saves | writing s | saves per s | queued when writing stopped | drain s | jobs per s while draining | missing | leaks | database MB |
|---|---|---|---|---|---|---|---|---|---|
| 10000 | 1305 | 53.8 | 24.2 | 1990 | 165 | 12.1 | 0 | 0 | 288 |

### 0151-measure-1000.jsonl: 1086 Source nodes (saves) when the row began

| row | writers | acked per s (n) | save p50 / p95 s | chat ask (the first half of a row) per s, p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | server cpu avg % / threads over 10% | runnable-wait s of 20 | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| write_chat | 1 | 4.32 (173) | 0.1713 / 0.2257 | 4.32, 0.0534 / 0.0827 | [('chat:stored', 173)] | 0 (0) | - | 0.5 / 0.9 (44, 0) | 447 | 126.3 / 4 | 5.0 | 1.8 | 0 / 0 |
| write_chat | 8 | 30.85 (617) | 0.0304 / 0.053 | 30.9, 0.1039 / 0.5442 | [('chat:accepted', 617)] | 30 (1414) | 47.3 | 23.9 / 25.7 (61, 0) | 350 | 191.7 / 5 | 63.1 | 1.4 | 0 / 0 |
| write_chat | 16 | 22.6 (452) | 0.0512 / 0.0952 | 22.65, 0.2287 / 1.7668 | [('chat:accepted', 452)] | 30 (1075) | 36.0 | 26.2 / 27.8 (60, 0) | 569 | 204.8 / 5 | 70.7 | 2.1 | 0 / 0 |
| write_chat | 32 | 19.05 (381) | 0.0971 / 0.607 | 18.1, 1.0234 / 3.5237 | [('chat:accepted', 381)] | 27 (836) | 31.2 | 27.8 / 29.7 (60, 0) | 771 | 222.9 / 6 | 69.7 | 1.6 | 0 / 0 |
| write_chat | 64 | 16.95 (339) | 0.2302 / 4.8308 | 15.65, 1.367 / 3.0522 | [('chat:accepted', 339)] | 22 (638) | 29.4 | 21.0 / 21.9 (60, 0) | 888 | 200.1 / 5 | 67.7 | 1.4 | 0 / 0 |
| write_save | 8 | 52.58 (631) | 0.044 / 0.1052 | -, - / - | [('chat:accepted', 631), ('save_only:exhausted', 994)] | 47 (753) | 15.9 | 14.0 / 19.0 (60, 0) | 102 | 117.2 / 5 | 16.5 | 5.3 | 0 / 0 |
| write_save | 32 | 52.33 (628) | 0.3999 / 1.7191 | -, - / - | [('chat:accepted', 628)] | 54 (725) | 13.5 | 21.1 / 26.8 (60, 0) | 202 | 185.1 / 5 | 58.7 | 9.5 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 525.36 | 0.0144 / 0.0211 | 30 | 133.3 | 150.5 | 1.7 |
| search 64 | 607.94 | 0.103 / 0.1396 | 29 | 146.8 | 150.6 | 3.4 |
| open 8 | 495.97 | 0.0145 / 0.0222 | 32 | 132.2 | 146.9 | 6.3 |
| open 64 | 655.04 | 0.0917 / 0.133 | 32 | 156.8 | 146.9 | 6.3 |
| ask 8 | 66.25 | 0.1186 / 0.1543 | 258 | 150.9 | 147.9 | 6.9 |
| ask 64 | 72.25 | 0.887 / 1.0685 | 258 | 165.6 | 151.6 | 4.7 |

branch ops (diff s, merge s): 0.22 / 0.02, 0.22 / 0.02

### 0151-measure-2500.jsonl: 4882 Source nodes (saves) when the row began

| row | writers | acked per s (n) | save p50 / p95 s | chat ask (the first half of a row) per s, p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | server cpu avg % / threads over 10% | runnable-wait s of 20 | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| write_chat | 1 | 2.08 (83) | 0.4197 / 0.4697 | 2.08, 0.0637 / 0.0979 | [('chat:stored', 83)] | 0 (0) | - | 0.5 / 0.9 (21, 0) | 476 | 76.3 / 5 | 2.3 | 2.0 | 0 / 0 |
| write_chat | 8 | 27.9 (558) | 0.035 / 0.0666 | 27.95, 0.1283 / 0.6403 | [('chat:accepted', 558)] | 48 (1275) | 26.3 | 26.4 / 30.2 (60, 0) | 345 | 185.8 / 5 | 62.5 | 1.0 | 0 / 0 |
| write_chat | 16 | 21.5 (430) | 0.0586 / 0.1206 | 21.4, 0.2512 / 2.2837 | [('chat:accepted', 430)] | 46 (1017) | 21.9 | 30.5 / 34.5 (60, 0) | 562 | 198.5 / 5 | 69.1 | 1.5 | 0 / 0 |
| write_chat | 32 | 17.9 (358) | 0.1028 / 0.4519 | 17.15, 0.9877 / 3.413 | [('chat:accepted', 358)] | 40 (789) | 19.6 | 29.6 / 34.9 (60, 0) | 750 | 207.1 / 5 | 67.5 | 1.4 | 0 / 0 |
| write_chat | 64 | 17.05 (341) | 0.2264 / 3.9811 | 15.2, 1.2475 / 3.2851 | [('chat:accepted', 341)] | 34 (638) | 18.8 | 25.5 / 30.2 (60, 0) | 897 | 180.1 / 5 | 64.2 | 1.7 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 203.7 | 0.0414 / 0.0605 | 87 | 151.1 | 549.0 | 2.1 |
| search 64 | 241.0 | 0.2952 / 0.3918 | 83 | 174.0 | 549.7 | 4.0 |
| open 8 | 487.96 | 0.014 / 0.0343 | 34 | 138.2 | 549.8 | 4.6 |
| open 64 | 604.62 | 0.0924 / 0.1767 | 34 | 154.9 | 550.1 | 5.2 |
| ask 8 | 30.95 | 0.2576 / 0.3227 | 452 | 131.5 | 551.3 | 6.0 |
| ask 64 | 36.35 | 1.7769 / 2.1612 | 450 | 144.3 | 555.3 | 4.6 |

branch ops (diff s, merge s): 1.17 / 0.08, 1.19 / 0.08

### 0151-measure-6000.jsonl: 6868 Source nodes (saves) when the row began

| row | writers | acked per s (n) | save p50 / p95 s | chat ask (the first half of a row) per s, p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | server cpu avg % / threads over 10% | runnable-wait s of 20 | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| write_chat | 1 | 1.58 (63) | 0.5682 / 0.6288 | 1.58, 0.0689 / 0.0941 | [('chat:stored', 63)] | 0 (0) | - | 0.5 / 1.1 (15, 0) | 502 | 70.6 / 4 | 1.7 | 1.9 | 0 / 0 |
| write_chat | 8 | 25.1 (502) | 0.0376 / 0.0698 | 25.15, 0.1321 / 0.694 | [('chat:accepted', 502)] | 67 (1168) | 17.4 | 32.2 / 40.0 (60, 0) | 356 | 176.6 / 5 | 62.1 | 0.7 | 0 / 0 |
| write_chat | 16 | 20.05 (401) | 0.0711 / 0.1461 | 20.0, 0.2934 / 2.6613 | [('chat:accepted', 401)] | 57 (959) | 16.9 | 35.0 / 41.1 (60, 0) | 567 | 200.0 / 5 | 69.3 | 1.3 | 0 / 0 |
| write_chat | 32 | 17.9 (358) | 0.1086 / 0.6542 | 17.0, 1.1232 / 3.0384 | [('chat:accepted', 358)] | 45 (769) | 16.9 | 31.2 / 39.8 (60, 0) | 729 | 200.5 / 5 | 68.4 | 1.8 | 0 / 0 |
| write_chat | 64 | 15.1 (302) | 0.3418 / 4.34 | 14.3, 1.4494 / 3.5799 | [('chat:accepted', 302)] | 36 (566) | 15.7 | 26.9 / 33.9 (60, 0) | 874 | 211.8 / 5 | 72.3 | 1.8 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 148.1 | 0.0576 / 0.0805 | 101 | 155.8 | 794.1 | 1.6 |
| search 64 | 205.0 | 0.3531 / 0.4422 | 102 | 177.0 | 794.3 | 3.9 |
| open 8 | 413.56 | 0.0159 / 0.0464 | 37 | 125.7 | 794.5 | 5.4 |
| open 64 | 548.62 | 0.0992 / 0.213 | 36 | 149.0 | 794.5 | 5.8 |
| ask 8 | 24.8 | 0.325 / 0.3852 | 513 | 126.8 | 795.4 | 7.0 |
| ask 64 | 29.65 | 2.1343 / 2.5121 | 521 | 146.2 | 795.5 | 5.3 |

branch ops (diff s, merge s): 1.7 / 0.13, 1.68 / 0.17

### 0151-measure-10000.jsonl: 10000 Source nodes (saves) when the row began

| row | writers | acked per s (n) | save p50 / p95 s | chat ask (the first half of a row) per s, p50 / p95 s | `work` | drain s (jobs queued after load) | jobs per s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | server cpu avg % / threads over 10% | runnable-wait s of 20 | load before | read-back missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| write_chat | 1 | 1.12 (45) | 0.8005 / 1.0091 | 1.12, 0.0797 / 0.1186 | [('chat:stored', 45)] | 0 (0) | - | 0.7 / 1.1 (11, 0) | 535 | 75.1 / 5 | 1.6 | 2.0 | 0 / 0 |
| write_chat | 8 | 25.95 (519) | 0.0344 / 0.0601 | 25.9, 0.1348 / 0.5038 | [('chat:accepted', 519)] | 96 (1181) | 12.3 | 38.9 / 52.7 (60, 0) | 314 | 157.7 / 5 | 52.6 | 1.0 | 0 / 0 |
| write_chat | 16 | 21.85 (437) | 0.0657 / 0.1465 | 21.65, 0.2826 / 2.4225 | [('chat:accepted', 437)] | 78 (1019) | 13.0 | 41.3 / 51.7 (60, 0) | 543 | 194.6 / 5 | 69.4 | 1.7 | 0 / 0 |
| write_chat | 32 | 18.15 (363) | 0.1034 / 0.6924 | 17.35, 1.0144 / 2.9058 | [('chat:accepted', 363)] | 58 (775) | 13.4 | 35.1 / 47.6 (60, 0) | 749 | 198.9 / 5 | 68.2 | 1.3 | 0 / 0 |
| write_chat | 64 | 15.3 (306) | 0.3393 / 4.7366 | 14.3, 1.4508 / 3.5876 | [('chat:accepted', 306)] | 50 (571) | 11.5 | 30.5 / 41.0 (60, 0) | 871 | 205.8 / 5 | 73.1 | 1.2 | 0 / 0 |
| write_save | 8 | 97.92 (1175) | 0.0543 / 0.1302 | -, - / - | [('chat:accepted', 1175), ('save_only:exhausted', 198)] | 214 (1399) | 6.5 | 31.0 / 45.8 (60, 0) | 65 | 159.1 / 5 | 34.1 | 4.3 | 0 / 0 |
| write_save | 32 | 4.5 (54) | 4.2978 / 11.1671 | -, - / - | [('chat:accepted', 54)] | 9 (59) | 6.3 | 14.5 / 18.0 (14, 0) | 224 | 24.2 / 0 | 6.4 | 7.0 | 0 / 0 |
| write_chat | 32 | 0.52 (13) | 7.7095 / 11.8167 | 1.6, 8.7636 / 14.5545 | [('chat:accepted', 13)] | 10 (27) | 2.6 | 6.0 / 9.1 (3, 0) | 1030 | 9.5 / 0 | 4.3 | 3.8 | 0 / 0 |
| write_save | 32 | 55.08 (661) | 0.4143 / 1.5354 | -, - / - | [('chat:accepted', 661)] | 123 (766) | 6.2 | 32.5 / 49.4 (60, 0) | 192 | 172.5 / 5 | 61.1 | 9.9 | 0 / 0 |
| write_chat | 8 | 18.96 (474) | 0.0505 / 0.1218 | 18.88, 0.2013 / 0.8431 | [('chat:accepted', 474)] | 97 (1060) | 10.9 | 47.2 / 61.7 (60, 6) | 346 | 167.1 / 5 | 75.8 | 1.5 | 0 / 0 |

| read op, clients | ok per s | p50 / p95 s | SQL xacts per request | server cpu avg % | RSS MB | load before |
|---|---|---|---|---|---|---|
| search 8 | 159.65 | 0.0566 / 0.0743 | 109 | 161.3 | 664.9 | 1.8 |
| search 64 | 207.65 | 0.3481 / 0.4401 | 111 | 178.3 | 665.1 | 4.4 |
| open 8 | 420.75 | 0.0148 / 0.0592 | 39 | 129.0 | 665.2 | 5.4 |
| open 64 | 540.13 | 0.0939 / 0.2543 | 38 | 153.8 | 665.2 | 5.6 |
| ask 8 | 24.25 | 0.3244 / 0.4189 | 487 | 124.5 | 666.2 | 7.0 |
| ask 64 | 29.15 | 2.1332 / 2.6756 | 489 | 142.4 | 670.5 | 4.1 |

branch ops (diff s, merge s): 2.1 / 0.15, 1.94 / 0.19

### By-property statement: buffers and execution time at each size (EXPLAIN (ANALYZE, BUFFERS) from psql; `old` = the 0133 hand-written statement used in 0147, `now` = the text the server runs after spec 0149, custom plan or forced generic plan)

| segment (Source nodes) | which | subject | rows from the candidate scan (CTE `cand`) | shared buffers (top node) | planning ms | execution ms | top plan nodes |
|---|---|---|---|---|---|---|---|
| check-300 (1086) | old, custom | arbitrary | - | 181 | 0.826 | 1.211 | Index Scan, Bitmap Heap Scan, Bitmap Index Scan, Index Scan Backward |
| check-300 (1086) | old, custom | most claimed | - | 227 | 0.863 | 1.174 | Index Scan, Bitmap Heap Scan, Bitmap Index Scan, Index Scan Backward |
| check-300 (1086) | now, custom | arbitrary | 10 | 79 | 0.646 | 0.216 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| check-300 (1086) | now, custom | most claimed | 22 | 161 | 0.595 | 0.291 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| check-300 (1086) | now, generic | most claimed | 22 | 161 | 0.567 | 0.291 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| measure-1000 (1086) | old, custom | arbitrary | - | 199 | 0.925 | 0.934 | Bitmap Heap Scan, Bitmap Index Scan, Index Scan, Index Scan Backward |
| measure-1000 (1086) | old, custom | most claimed | - | 269 | 0.917 | 0.984 | Bitmap Heap Scan, Bitmap Index Scan, Index Scan, Index Scan Backward |
| measure-1000 (1086) | now, custom | arbitrary | 10 | 79 | 0.677 | 0.230 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| measure-1000 (1086) | now, custom | most claimed | 22 | 161 | 0.675 | 0.393 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| measure-1000 (1086) | now, generic | most claimed | 22 | 161 | 0.648 | 0.319 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| measure-2500 (4882) | old, custom | arbitrary | - | 1000+1 read | 1.040 | 3.701 | Bitmap Heap Scan, Bitmap Index Scan, Index Scan, Index Scan Backward |
| measure-2500 (4882) | old, custom | most claimed | - | 1225 | 1.015 | 4.133 | Bitmap Heap Scan, Bitmap Index Scan, Index Scan, Index Scan Backward |
| measure-2500 (4882) | now, custom | arbitrary | 50 | 461 | 0.734 | 0.874 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| measure-2500 (4882) | now, custom | most claimed | 82 | 749 | 0.914 | 1.658 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| measure-2500 (4882) | now, generic | most claimed | 82 | 749 | 1.011 | 1.848 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| measure-6000 (6868) | old, custom | arbitrary | - | 1343+4 read | 1.488 | 7.908 | Bitmap Heap Scan, Bitmap Index Scan, Index Scan, Index Scan Backward |
| measure-6000 (6868) | old, custom | most claimed | - | 1667 | 1.634 | 9.166 | Bitmap Heap Scan, Bitmap Index Scan, Index Scan, Index Scan Backward |
| measure-6000 (6868) | now, custom | arbitrary | 60 | 551 | 0.824 | 1.026 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| measure-6000 (6868) | now, custom | most claimed | 106 | 963 | 0.883 | 1.950 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| measure-6000 (6868) | now, generic | most claimed | 106 | 963 | 0.898 | 3.042 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| measure-10000 (10000) | old, custom | arbitrary | - | 1890+41 read | 1.009 | 7.159 | Bitmap Heap Scan, Bitmap Index Scan, Index Scan, Index Scan Backward |
| measure-10000 (10000) | old, custom | most claimed | - | 2239+58 read | 1.025 | 7.490 | Bitmap Heap Scan, Bitmap Index Scan, Index Scan, Index Scan Backward |
| measure-10000 (10000) | now, custom | arbitrary | 88 | 797+4 read | 0.806 | 1.344 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| measure-10000 (10000) | now, custom | most claimed | 140 | 1271 | 0.655 | 1.752 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |
| measure-10000 (10000) | now, generic | most claimed | 140 | 1271 | 0.608 | 1.731 | Bitmap Heap Scan, Bitmap Index Scan, CTE Scan, Index Scan, Index Scan Backward |

### Snapshots (memory, size, queue)

| segment | when | server RSS MB | database MB | free GB | queue |
|---|---|---|---|---|---|
| measure-1000 | 02:54:04 | 55.7 | 38 | 16.1 | None |
| measure-1000 | 02:57:29 | 151.6 | 41 | 16.1 | None |
| measure-1000 | 03:05:55 | 525.8 | 94 | 16.1 | None |
| measure-1000 | 03:11:45 | 640.2 | 151 | 16.1 | None |
| measure-2500 | 03:12:11 | 96.5 | 151 | 16.1 | queued=1 |
| measure-2500 | 03:15:40 | 555.3 | 152 | 16.2 | None |
| measure-2500 | 03:25:08 | 1045.9 | 207 | 16.2 | None |
| measure-2500 | 03:25:08 | 1045.9 | 207 | 16.2 | None |
| measure-6000 | 03:25:20 | 164.6 | 207 | 16.1 | queued=1 |
| measure-6000 | 03:28:49 | 795.5 | 209 | 16.1 | None |
| measure-6000 | 03:38:53 | 1295.1 | 259 | 16.0 | None |
| measure-6000 | 03:38:53 | 1295.1 | 259 | 16.0 | None |
| measure-10000 | 03:42:45 | 191.9 | 287 | 15.9 | queued=1 |
| measure-10000 | 03:46:15 | 670.5 | 288 | 15.9 | None |
| measure-10000 | 03:57:39 | 1182.5 | 342 | 15.8 | None |
| measure-10000 | 04:18:21 | 1260.7 | 454 | 15.4 | None |
