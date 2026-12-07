### Run-to-run spread seen by 0122 (the same row run twice or more)
- search 8 at 8.5k ok/s: 141.89 and 113.85: range 20 percent
- search 64 at 8.5k ok/s: 166.81 and 146.52: range 12 percent
- open 64 at 8.5k ok/s: 486.12 and 439.57: range 10 percent
- 1 writer save at 8.6k s: 8.7183 and 8.5157: range 2 percent
- 8 writers empty ok/s: 12.45 and 15.4: range 19 percent
- 1 writer empty ok/s: 3.1 and 4.45: range 30 percent
- 64 writers empty ok/s: 6.1 and 7.75: range 21 percent

A difference smaller than the widest of these (30 percent) is called 'inside spread'; a throughput or time that differs by more is called 'outside'.

### Seeding by chat saves, 8 writers (records per second per band; 0122 reported at 500, 1000, 3499 and 5999 only)
| source | records at the end of the band | band s | band rate /s | cumulative /s | RSS MB | queued jobs | load |
|---|---|---|---|---|---|---|---|
| 0122 (0122-results-size-s1) | 500 | 37.7 | 13.3 | 13.3 | 46.6 | leased=19,queued=929 | 6.3 |
| 0122 (0122-results-size-s1) | 1000 | 147.4 | 3.4 | 5.4 | 163.3 | leased=20,queued=992 | 5.5 |
| 0122 (0122-results-size-s2) | 3499 | 1158.1 | 2.2 | 2.2 | 335.2 | leased=14,queued=4889 | 8.7 |
| 0122 (0122-results-size-s2) | 5999 | 1837.8 | 1.4 | 1.7 | 565.3 | leased=18,queued=9775 | 7.0 |
| 0124 (0124-seed-A) | 500 | 21.4 | 23.4 | 23.4 | 42.2 | leased=19,queued=930 | 3.2 |
| 0124 (0124-seed-A) | 1000 | 113.9 | 4.4 | 7.4 | 209.5 | None | 1.9 |
| 0124 (0124-seed-B) | 2156 | 26.6 | 18.8 | 18.8 | 75.7 | leased=7,queued=989 | 4.2 |
| 0124 (0124-seed-B) | 2656 | 29.5 | 16.9 | 17.8 | 76.8 | leased=7,queued=1987 | 4.2 |
| 0124 (0124-seed-B) | 3156 | 32.8 | 15.2 | 16.9 | 80.9 | leased=20,queued=2965 | 6.2 |
| 0124 (0124-seed-B) | 3656 | 32.3 | 15.5 | 16.5 | 83.3 | leased=20,queued=3968 | 6.5 |
| 0124 (0124-seed-B) | 4156 | 32.3 | 15.5 | 16.3 | 90.2 | leased=20,queued=4966 | 6.3 |
| 0124 (0124-seed-B) | 4656 | 34.5 | 14.5 | 16.0 | 96.3 | leased=20,queued=5965 | 6.6 |
| 0124 (0124-seed-B) | 5156 | 36.7 | 13.6 | 15.6 | 102.4 | leased=20,queued=6965 | 7.5 |
| 0124 (0124-seed-B) | 5656 | 39.0 | 12.8 | 15.2 | 109.0 | leased=39,queued=7932 | 7.9 |
| 0124 (0124-seed-C) | 6864 | 39.9 | 12.5 | 12.5 | 174.9 | leased=21,queued=977 | 4.4 |
| 0124 (0124-seed-C) | 7364 | 42.7 | 11.7 | 12.1 | 178.2 | leased=21,queued=1978 | 5.6 |
| 0124 (0124-seed-C) | 7864 | 44.8 | 11.2 | 11.8 | 182.0 | leased=21,queued=2976 | 5.6 |

Seed events (segment totals; 'drain' is the wait for the job table to be idle after the writers stopped):
| source | segment | records seeded | writing s | rec/s | drain s | RSS MB | database MB | missing | leaks | load |
|---|---|---|---|---|---|---|---|---|---|---|
| 0122 | 0122-results-size-s1 | 1000 | 185.2 | 5.4 | 128.5 | 203.0 | 34 | 0 | 0 | 5.8 |
| 0122 | 0122-results-size-s2 | 5012 | 3004.2 | 1.7 | 4262.4 | 1070.0 | 162 | 0 | 0 | 3.2 |
| 0124 | 0124-seed-A | 1000 | 135.4 | 7.4 | 8.1 | 209.6 | 37 | 0 | 0 | 1.8 |
| 0124 | 0124-seed-B | 4353 | 383.5 | 11.4 | 2529.2 | 1075.4 | 157 | 0 | 0 | 1.9 |
| 0124 | 0124-seed-C | 1636 | 143.0 | 11.4 | 1728.5 | 1341.6 | 212 | 0 | 0 | 1.9 |

`xacts/ack` counts every SQL transaction of the database in the level window per acknowledged save, so it holds requests the previous level dropped unless a `settle` row preceded the level (0124 largest size only: idle rate 1.4 to 1.8 per second).

### Write rows (20 s; one writer 40 s in 0124, 30 s in 0122's size rows). Time is per `write_chat` = ask then save; `save` is the save alone. 0122 has no write row at 1k or 6k: its empty-graph rows (PW*, runs w, w2, w4) stand in
| size | row | 0122: size, ok/s, save p50 s, write p50 s, xacts/ack, drain s, ack to readable p50 s, load | 0124: same | ok/s ratio | spread |
|---|---|---|---|---|---|
| 1k | 1 writers | empty graph: 3.1 ok/s, save 0.21 s, load 6.3 / 3.8 ok/s, save 0.17 s, load 5.0 / 4.45 ok/s, save 0.17 s, load 1.0 | 1000, 0.75, 1.26, 1.3151, 785, 0.0, 0.2, 6.9 | - | no 0122 row at this size |
| 1k | 8 writers | empty graph: 12.45 ok/s, save 0.06 s, load 6.2 / 15.25 ok/s, save 0.06 s, load 4.0 / 15.4 ok/s, save 0.05 s, load 0.9 | 1000, 21.9, 0.04, 0.2099, 450, 115.0, 51.8, 3.7 | - | no 0122 row at this size |
| 1k | 64 writers | empty graph: 6.1 ok/s, save 1.02 s, load 5.8 / 7.15 ok/s, save 0.72 s, load 4.2 / 7.75 ok/s, save 0.39 s, load 1.9 | 1000, 6.25, 0.71, 6.9907, 1128, 28.0, 19.4, 1.8 | - | no 0122 row at this size |
| 6k | 1 writers | empty graph: 3.1 ok/s, save 0.21 s, load 6.3 / 3.8 ok/s, save 0.17 s, load 5.0 / 4.45 ok/s, save 0.17 s, load 1.0 | 6006, 0.13, 7.38, 7.4469, 7065, 7.3, 0.1, 8.8 | - | no 0122 row at this size |
| 6k | 8 writers | empty graph: 12.45 ok/s, save 0.06 s, load 6.2 / 15.25 ok/s, save 0.06 s, load 4.0 / 15.4 ok/s, save 0.05 s, load 0.9 | 6006, 13.35, 0.07, 0.3853, 466, 236.0, 107.2, 4.2 | - | no 0122 row at this size |
| 6k | 64 writers | empty graph: 6.1 ok/s, save 1.02 s, load 5.8 / 7.15 ok/s, save 0.72 s, load 4.2 / 7.75 ok/s, save 0.39 s, load 1.9 | 6006, 2.4, 7.55, 14.7149, 1358, 34.2, 21.8, 1.4 | - | no 0122 row at this size |
| largest | 1 writers | 8617, 0.1, 8.52, 8.8836, 799, 4.2, None, 1.8 | 7999, 0.1, 9.36, 9.4217, 800, 5.2, 0.5, 5.3 | 1.00x | inside spread |
| largest | 8 writers | 8574, 1.95, 0.71, 2.1899, 279, 63.1, 29.9, 1.6 | 7999, 11.15, 0.08, 0.3986, 398, 265.2, 132.4, 1.4 | 5.72x | outside spread |
| largest | 64 writers | no row | 7999, 0.85, 6.56, 15.5504, 2988, 11.4, 6.8, 0.6 | - | no 0122 row at this size |

### Read rows (ok per second; p95 s; load) at 8 and 64 clients
| size | op, clients | 0122: size, ok/s, p50 s, p95 s, xacts/op, load | 0124: same | ok/s ratio | spread |
|---|---|---|---|---|---|
| 1k | search 8 | 999, 262.6, 0.028, 0.047, 35, 5.8 | 1000, 395.2, 0.019, 0.028, 35, 1.6 | 1.51x | outside spread |
| 1k | search 64 | 999, 351.6, 0.175, 0.285, 34, 7.1 | 1000, 519.6, 0.12, 0.181, 34, 3.5 | 1.48x | outside spread |
| 1k | open 8 | 999, 271.4, 0.026, 0.045, 33, 10.1 | 1000, 455.0, 0.016, 0.024, 31, 5.9 | 1.68x | outside spread |
| 1k | open 64 | 999, 417.3, 0.147, 0.227, 31, 10.4 | 1000, 560.8, 0.11, 0.162, 32, 6.3 | 1.34x | inside spread |
| 1k | ask 8 | 999, 11.5, 0.68, 1.04, 390, 11.2 | 1000, 15.6, 0.5, 0.731, 391, 7.3 | 1.35x | inside spread |
| 1k | ask 64 | 999, 13.0, 5.073, 7.256, 396, 11.2 | 1000, 19.9, 3.18, 5.013, 383, 7.2 | 1.54x | outside spread |
| 6k | search 8 | 6009, 117.5, 0.071, 0.102, 111, 3.1 | 6006, 116.1, 0.072, 0.102, 113, 1.3 | 0.99x | inside spread |
| 6k | search 64 | 6009, 147.1, 0.434, 0.642, 111, 4.7 | 6006, 171.6, 0.385, 0.563, 111, 3.6 | 1.17x | inside spread |
| 6k | open 8 | 6009, 310.6, 0.022, 0.059, 35, 6.2 | 6006, 388.9, 0.017, 0.048, 36, 5.9 | 1.25x | inside spread |
| 6k | open 64 | 6009, 444.8, 0.124, 0.235, 36, 6.8 | 6006, 485.6, 0.112, 0.267, 36, 5.9 | 1.09x | inside spread |
| 6k | ask 8 | 6009, 3.9, 2.039, 2.59, 1565, 9.5 | 6006, 4.7, 1.724, 2.087, 1537, 6.6 | 1.19x | inside spread |
| 6k | ask 64 | 6009, 3.4, 14.808, 16.992, 1747, 8.6 | 6006, 5.3, 12.017, 14.115, 1570, 7.3 | 1.56x | outside spread |
| largest | search 8 | 8617, 141.9, 0.059, 0.085, 114, 1.9 | 7999, 113.5, 0.072, 0.104, 113, 1.2 | 0.80x | inside spread |
| largest | search 64 | 8499, 146.5, 0.475, 0.624, 113, 3.3 | 7999, 171.9, 0.369, 0.562, 113, 3.4 | 1.17x | inside spread |
| largest | open 8 | 8499, 291.5, 0.022, 0.075, 38, 5.6 | 7999, 345.9, 0.019, 0.062, 36, 5.4 | 1.19x | inside spread |
| largest | open 64 | 8499, 439.6, 0.118, 0.335, 38, 6.6 | 7999, 477.5, 0.109, 0.288, 37, 6.7 | 1.09x | inside spread |
| largest | ask 8 | 8499, 3.9, 2.023, 2.451, 1042, 9.5 | 7999, 4.6, 1.766, 2.183, 1405, 8.1 | 1.19x | inside spread |
| largest | ask 64 | 8499, 3.2, 15.298, 18.018, 1183, 8.3 | 7999, 4.1, 12.767, 17.013, 1531, 8.0 | 1.28x | inside spread |

### Memory and database (snapshots after the reads, deep)
- 0122 0122-results-size-writes at 8574: database 223 MB, server RSS 1182.4 MB, node versions 86482, commits 38556, load 2.6
- 0122 0122-results-size-s1 at 999: database 34 MB, server RSS 203.0 MB, node versions 11450, commits 4957, load 5.8
- 0122 0122-results-size-s1 at 999: database 35 MB, server RSS 182.4 MB, node versions 11450, commits 4957, load 9.9
- 0122 0122-results-size-s1 at 999: database 36 MB, server RSS 168.1 MB, node versions 11696, commits 5060, load 8.2
- 0122 0122-results-size-s2 at 6009: database 162 MB, server RSS 1070.0 MB, node versions 65491, commits 27979, load 3.2
- 0122 0122-results-size-s2 at 6009: database 160 MB, server RSS 1070.8 MB, node versions 65491, commits 27979, load 8.8
- 0122 0122-results-size-s2 at 6009: database 160 MB, server RSS 1070.8 MB, node versions 65558, commits 28012, load 6.7
- 0122 0122-results-size-s3 at 8499: database 219 MB, server RSS 1231.8 MB, node versions 85114, commits 37937, load 1.5
- 0122 0122-results-size-s3 at 8499: database 219 MB, server RSS 1170.4 MB, node versions 85114, commits 37937, load 9.2
- 0122 0122-results-size-s3 at 8499: database 219 MB, server RSS 1170.7 MB, node versions 85152, commits 37956, load 8.3
- 0122 0122-results-size-s3 at 8499: database 220 MB, server RSS 1359.8 MB, node versions 85534, commits 38150, load 1.2
- 0122 0122-results-size-diag at 8499: database 221 MB, server RSS 1151.9 MB, node versions 86003, commits 38347, load 3.2
- 0122 0122-results-w at 0: database 13 MB, server RSS 53.7 MB, node versions 1271, commits 839, load 6.1
- 0122 0122-results-w at 0: database 17 MB, server RSS 87.7 MB, node versions 3684, commits 1561, load 6.1
- 0122 0122-results-w at 0: database 13 MB, server RSS 56.3 MB, node versions 1801, commits 712, load 5.7
- 0122 0122-results-w at 0: database 10 MB, server RSS 54.1 MB, node versions 536, commits 232, load 6.9
- 0122 0122-results-w at 0: database 20 MB, server RSS 112.6 MB, node versions 4826, commits 1970, load 6.1
- 0122 0122-results-w at 0: database 12 MB, server RSS 65.3 MB, node versions 1600, commits 635, load 8.9
- 0122 0122-results-w2 at 0: database 13 MB, server RSS 56.2 MB, node versions 1499, commits 982, load 4.0
- 0122 0122-results-w2 at 0: database 20 MB, server RSS 101.5 MB, node versions 4492, commits 1888, load 4.4
- 0122 0122-results-w2 at 0: database 13 MB, server RSS 66.9 MB, node versions 2045, commits 801, load 7.3
- 0122 0122-results-w2 at 0: database 10 MB, server RSS 53.9 MB, node versions 530, commits 229, load 7.0
- 0122 0122-results-w2 at 0: database 20 MB, server RSS 116.1 MB, node versions 5035, commits 2059, load 7.5
- 0122 0122-results-w2 at 0: database 12 MB, server RSS 66.4 MB, node versions 1528, commits 612, load 8.1
- 0122 0122-results-w4 at 0: database 14 MB, server RSS 57.6 MB, node versions 1632, commits 1051, load 0.9
- 0122 0122-results-w4 at 0: database 20 MB, server RSS 43.5 MB, node versions 4662, commits 1982, load 2.1
- 0122 0122-results-w4 at 0: database 14 MB, server RSS 65.6 MB, node versions 2168, commits 858, load 4.0
- 0122 0122-results-w4 at 0: database 10 MB, server RSS 53.9 MB, node versions 605, commits 266, load 4.4
- 0122 0122-results-w4 at 0: database 23 MB, server RSS 128.7 MB, node versions 6108, commits 2481, load 2.8
- 0122 0122-results-w4 at 0: database 13 MB, server RSS 64.0 MB, node versions 1664, commits 655, load 7.2
- 0124 0124-measure-1000 at 1000: database 37 MB, server RSS 46.2 MB, node versions 11543, commits 5001, load 1.6
- 0124 0124-measure-1000 at 1000: database 38 MB, server RSS 135.9 MB, node versions 11543, commits 5001, load 6.9
- 0124 0124-measure-1000 at 1000: database 52 MB, server RSS 323.5 MB, node versions 18837, commits 8258, load 3.5
- 0124 0124-measure-6000 at 6006: database 158 MB, server RSS 122.9 MB, node versions 65608, commits 28066, load 1.4
- 0124 0124-measure-6000 at 6006: database 158 MB, server RSS 462.7 MB, node versions 65608, commits 28066, load 8.8
- 0124 0124-measure-6000 at 6006: database 168 MB, server RSS 1067.8 MB, node versions 69769, commits 29860, load 2.6
- 0124 0124-measure-8000 at 7999: database 212 MB, server RSS 152.6 MB, node versions 87359, commits 37324, load 1.2
- 0124 0124-measure-8000 at 7999: database 213 MB, server RSS 777.4 MB, node versions 87359, commits 37324, load 9.5
- 0124 0124-measure-8000 at 7999: database 220 MB, server RSS 1385.3 MB, node versions 90688, commits 38747, load 2.1
- 0124 0124-measure-8000 at 7999: database 227 MB, server RSS 1442.0 MB, node versions 93263, commits 39844, load 1.6
- 0124 0124-seed-A at 998: database 37 MB, server RSS 209.6 MB, node versions 11543, commits 5001, load 1.8
- 0124 0124-seed-B at 6005: database 157 MB, server RSS 1075.4 MB, node versions 65608, commits 28066, load 1.9
- 0124 0124-seed-C at 7998: database 212 MB, server RSS 1341.6 MB, node versions 87359, commits 37324, load 1.9
