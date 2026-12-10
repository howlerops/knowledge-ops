### Write levels
| session | server | store | env | workload | clients | acked | per s | p50 s | p95 s | errors | work | queued after load | queued0 s | idle s | ack to readable p50/p95/max s (n, >60 s) | missing | leaks | dead | load |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| OW1 | omni | s3 | {} | write_chat | 1 | 5 | 0.25 | 3.5665 | 4.3272 | - | {"chat:stored":5} | None | 0.0 | 0.0 | 0.1/0.1/0.1 (1, 0) | 0 | 0 | 0 | 1.7 |
| OW8 | omni | s3 | {} | write_chat | 8 | 24 | 1.2 | 5.1644 | 7.2641 | - | {"chat:accepted":24} | leased=1,queued=46 | 26.0 | 26.0 | 16.7/22.3/22.3 (5, 0) | 0 | 0 | 0 | 1.5 |
| OW64 | omni | s3 | {} | write_chat | 64 | 0 | 0 | - | - | - | {} | None | - | - | -/-/- (-, -) | - | - | 0 | 1.2 |
| OW256 | omni | s3 | {} | write_chat | 256 | 0 | 0 | - | - | - | {} | None | - | - | -/-/- (-, -) | - | - | 0 | 1.6 |
| OW1c1 | omni | s3 | {"KO_INGEST_COALESCE":"1"} | write_chat | 1 | 5 | 0.25 | 3.5855 | 4.4282 | - | {"chat:stored":5} | None | 0.0 | 0.0 | 3.5/3.5/3.5 (1, 0) | 0 | 0 | 0 | 1.8 |
| OW8c1 | omni | s3 | {"KO_INGEST_COALESCE":"1"} | write_chat | 8 | 23 | 1.15 | 5.0993 | 6.6577 | - | {"chat:accepted":23} | leased=2,queued=44 | 28.1 | 29.1 | None/None/105.6 (5, 5) | 23 | 0 | 92 | 1.6 |
| OW64c1 | omni | s3 | {"KO_INGEST_COALESCE":"1"} | write_chat | 64 | 0 | 0 | - | - | - | {} | None | - | - | -/-/- (-, -) | - | - | 0 | 0.9 |
| OW256c1 | omni | s3 | {"KO_INGEST_COALESCE":"1"} | write_chat | 256 | 0 | 0 | - | - | - | {} | None | - | - | -/-/- (-, -) | - | - | 0 | 1.0 |
| MW1 | mem | memory | {} | write_chat | 1 | 280 | 14.0 | 0.0664 | 0.1076 | - | {"chat:stored":280} | None | 0.0 | 0.0 | 0.5/1.0/1.0 (76, 0) | 0 | 0 | 0 | 1.4 |
| MW8 | mem | memory | {} | write_chat | 8 | 970 | 48.51 | 0.091 | 0.4741 | - | {"chat:accepted":970} | leased=11,queued=2032 | 45.9 | 45.9 | 23.8/40.2/44.6 (100, 0) | 0 | 0 | 0 | 1.1 |
| MW64 | mem | memory | {} | write_chat | 64 | 500 | 25.0 | 0.5572 | 14.2595 | - | {"chat:accepted":500} | leased=1,queued=1288 | 27.1 | 27.1 | 20.5/34.7/37.4 (81, 0) | 0 | 0 | 0 | 1.6 |
| MW256 | mem | memory | {} | write_chat | 256 | 1307 | 65.36 | 3.3973 | 5.0386 | - | {"chat:accepted":1307} | leased=25,queued=3091 | 89.6 | 89.6 | 28.4/32.9/33.0 (60, 0) | 0 | 0 | 0 | 2.2 |
| MW1c1 | mem | memory | {"KO_INGEST_COALESCE":"1"} | write_chat | 1 | 270 | 13.5 | 0.0746 | 0.1105 | - | {"chat:stored":270} | None | 0.0 | 0.0 | 0.5/0.9/1.0 (76, 0) | 0 | 0 | 0 | 1.4 |
| MW8c1 | mem | memory | {"KO_INGEST_COALESCE":"1"} | write_chat | 8 | 1067 | 53.35 | 0.0848 | 0.4682 | - | {"chat:accepted":1067} | leased=1,queued=2397 | 215.0 | 215.0 | 32.7/173.2/206.7 (77, 8) | 0 | 0 | 0 | 1.1 |
| MW64c1 | mem | memory | {"KO_INGEST_COALESCE":"1"} | write_chat | 64 | 472 | 23.6 | 0.4798 | 12.7741 | - | {"chat:accepted":472} | leased=1,queued=1458 | 83.0 | 83.0 | 30.9/84.7/86.4 (75, 15) | 0 | 0 | 0 | 1.0 |
| MW256c1 | mem | memory | {"KO_INGEST_COALESCE":"1"} | write_chat | 256 | 1341 | 67.06 | 3.2591 | 4.843 | - | {"chat:accepted":1341} | leased=11,queued=3217 | 286.7 | 286.7 | 36.9/49.8/50.8 (60, 0) | 0 | 0 | 0 | 1.4 |
| OW4 | omni | s3 | {} | write_chat | 4 | 26 | 1.3 | 2.2053 | 3.0211 | - | {"chat:accepted":26} | leased=1,queued=52 | 27.1 | 27.1 | 18.7/23.8/23.8 (5, 0) | 0 | 0 | 0 | 1.0 |
| OW16 | omni | s3 | {} | write_chat | 16 | 15 | 0.75 | 11.8422 | 16.0931 | - | {"chat:accepted":15} | leased=1,queued=26 | 17.7 | 17.7 | None/None/87.6 (3, 3) | 15 | 0 | 54 | 1.3 |
| OW32 | omni | s3 | {} | write_chat | 32 | 0 | 0 | - | - | - | {} | None | - | - | -/-/- (-, -) | - | - | 0 | 0.9 |
| OW64L | omni | s3 | {} | write_chat | 64 | 73 | 0.61 | 15.4453 | 29.809 | {"client:exception:RuntimeError":25,"thread_create:4xx:409":25} | {"chat:accepted":73} | leased=20,queued=139 | 63.5 | 63.5 | 68.3/86.5/86.5 (17, 13) | 0 | 0 | 0 | 1.4 |
| OW256L | omni | s3 | {} | write_chat | 256 | 37 | 0.31 | 20.8534 | 49.5843 | {"client:exception:RuntimeError":207,"thread_create:4xx:409":207} | {"chat:accepted":37} | leased=1,queued=82 | 33.3 | 36.4 | 43.9/60.8/60.8 (9, 1) | 0 | 0 | 0 | 2.0 |
| OW8c1r2 | omni | s3 | {"KO_INGEST_COALESCE":"1","RUST_LOG":"info"} | write_chat | 8 | 24 | 1.2 | 4.9703 | 7.1226 | - | {"chat:accepted":24} | leased=1,queued=47 | 70.6 | 70.6 | 45.8/64.4/64.4 (5, 1) | 0 | 0 | 0 | 2.0 |
| OW8r2 | omni | s3 | {"RUST_LOG":"info"} | write_chat | 8 | 25 | 1.25 | 5.2711 | 6.284 | - | {"chat:accepted":25} | leased=1,queued=48 | 23.9 | 23.9 | 13.4/20.0/20.0 (5, 0) | 0 | 0 | 0 | 1.9 |
| OW8c1r3 | omni | s3 | {"KO_INGEST_COALESCE":"1","RUST_LOG":"info"} | write_chat | 8 | 24 | 1.2 | 5.4347 | 6.9433 | - | {"chat:accepted":24} | leased=2,queued=44 | 21.9 | 21.9 | None/None/98.4 (5, 5) | 24 | 0 | 92 | 1.5 |
| OW16x1 | omni | s3 | {"RUST_LOG":"info"} | write_chat | 16 | 13 | 0.65 | 12.6453 | 19.0764 | - | {"chat:accepted":13} | leased=1,queued=24 | 17.8 | 17.8 | 9.9/12.4/12.4 (3, 0) | 0 | 0 | 0 | 1.2 |
| OW16x2 | omni | s3 | {"RUST_LOG":"info"} | write_chat | 16 | 15 | 0.75 | 12.412 | 21.5782 | - | {"chat:accepted":15} | leased=1,queued=27 | 17.7 | 17.7 | 11.0/13.3/13.3 (3, 0) | 0 | 0 | 0 | 1.3 |
| OW16x3 | omni | s3 | {"RUST_LOG":"info"} | write_chat | 16 | 15 | 0.75 | 11.8885 | 17.395 | - | {"chat:accepted":15} | leased=1,queued=27 | 17.7 | 17.7 | 11.6/13.5/13.5 (3, 0) | 0 | 0 | 0 | 0.8 |
| OI4 | omni | s3 | {} | write_interview | 4 | 0 | 0.0 | nan | nan | {"iv_create:4xx:409":144,"iv_start:4xx:409":72,"write_interview:4xx:409":216} | {} | None | - | - | -/-/- (-, -) | - | - | 0 | 0.7 |
| OI8 | omni | s3 | {} | write_interview | 8 | 0 | 0.0 | nan | nan | {"iv_create:4xx:409":414,"iv_start:4xx:409":69,"write_interview:4xx:409":483} | {} | None | - | - | -/-/- (-, -) | - | - | 0 | 0.8 |
| OU8 | omni | s3 | {} | write_file | 8 | 29 | 1.45 | 2.5123 | 3.4478 | {"write_file:4xx:409":44} | {"file:accepted":29} | leased=1,queued=21 | 8.4 | 8.4 | None/None/None (0, 0) | 0 | 0 | 0 | 1.0 |
| MI4 | mem | memory | {} | write_interview | 4 | 297 | 14.85 | 0.2555 | 0.387 | {"iv_create:4xx:409":23,"iv_start:4xx:409":54,"write_interview:4xx:409":77} | {"interview_complete:200:done":297} | None | 0.0 | 0.0 | None/None/None (0, 0) | 0 | 0 | 0 | 1.5 |
| MI8 | mem | memory | {} | write_interview | 8 | 312 | 15.6 | 0.4874 | 0.6915 | {"iv_create:4xx:409":14,"iv_start:4xx:409":40,"write_interview:4xx:409":54} | {"interview_complete:200:done":312} | None | 0.0 | 0.0 | None/None/None (0, 0) | 0 | 0 | 0 | 1.2 |
| MU8 | mem | memory | {} | write_file | 8 | 1696 | 84.8 | 0.0776 | 0.2069 | {"write_file:4xx:409":42} | {"file:accepted":1696} | leased=1,queued=951 | 22.0 | 22.0 | None/None/None (0, 0) | 0 | 0 | 0 | 1.3 |
| RU1 | omni | s3 | {} | write_chat | 4 | 21 | 1.75 | 1.8242 | 2.2529 | - | {"chat:accepted":21} | leased=1,queued=40 | - | - | -/-/- (-, -) | - | - | 0 | 1.8 |
| RU2 | omni | s3 | {} | write_chat | 4 | 20 | 1.67 | 1.7592 | 2.6776 | - | {"chat:accepted":20} | leased=1,queued=39 | - | - | -/-/- (-, -) | - | - | 0 | 0.8 |
| RU3 | omni | s3 | {} | write_chat | 4 | 20 | 1.67 | 1.8532 | 2.3668 | - | {"chat:accepted":20} | leased=1,queued=40 | - | - | -/-/- (-, -) | - | - | 0 | 1.0 |
| WR1 | omni | s3 | {} | write_chat | 16 | 14 | 0.7 | 12.7102 | 18.9582 | - | {"chat:accepted":14} | leased=14,queued=13 | 15.6 | 15.6 | None/None/85.1 (3, 3) | 14 | 0 | 54 | 1.6 |
| WR2 | omni | s3 | {} | write_chat | 16 | 15 | 0.75 | 12.0612 | 18.7188 | - | {"chat:accepted":15} | leased=1,queued=26 | 18.8 | 18.8 | 11.6/13.1/13.1 (3, 0) | 0 | 0 | 0 | 1.5 |
| WR3 | omni | s3 | {} | write_chat | 16 | 16 | 0.8 | 11.1872 | 16.5758 | - | {"chat:accepted":16} | leased=1,queued=29 | 18.8 | 18.8 | 11.8/13.6/13.6 (3, 0) | 0 | 0 | 0 | 1.4 |
| WR4 | omni | s3 | {} | write_chat | 16 | 14 | 0.7 | 12.6849 | 18.1711 | - | {"chat:accepted":14} | leased=1,queued=26 | 17.8 | 17.8 | 11.0/12.6/12.6 (3, 0) | 0 | 0 | 0 | 1.5 |

Model calls by purpose during the level window:
- OW1 write_chat x1: conflict=5,extraction=6,memory=6,router=6,summary=36
- OW8 write_chat x8: extraction=47,memory=8,router=32
- OW64 write_chat x64: memory=25,router=31
- OW256 write_chat x256: memory=15,router=18
- OW1c1 write_chat x1: conflict=5,extraction=6,memory=6,router=6,summary=36
- OW8c1 write_chat x8: extraction=46,memory=8,router=31
- OW64c1 write_chat x64: memory=25,router=31
- OW256c1 write_chat x256: memory=16,router=19
- MW1 write_chat x1: conflict=323,extraction=324,memory=324,router=324,summary=1025
- MW8 write_chat x8: conflict=314,extraction=780,memory=173,router=1201,summary=4913
- MW64 write_chat x64: conflict=297,extraction=50,memory=212,router=913,summary=7778
- MW256 write_chat x256: extraction=68,memory=5,router=1607
- MW1c1 write_chat x1: conflict=318,extraction=319,memory=320,router=320,summary=969
- MW8c1 write_chat x8: conflict=109,extraction=1119,memory=84,router=1282,summary=5220
- MW64c1 write_chat x64: conflict=100,extraction=186,memory=118,router=898,summary=8784
- MW256c1 write_chat x256: extraction=84,memory=3,router=1658
- OW4 write_chat x4: extraction=53,memory=4,router=30
- OW16 write_chat x16: extraction=27,memory=16,router=31
- OW32 write_chat x32: memory=27,router=32
- OW64L write_chat x64: extraction=173,memory=39,router=131
- OW256L write_chat x256: extraction=94,memory=40,router=93
- OW8c1r2 write_chat x8: extraction=48,memory=8,router=32
- OW8r2 write_chat x8: extraction=49,memory=8,router=33
- OW8c1r3 write_chat x8: extraction=46,memory=8,router=32
- OW16x1 write_chat x16: extraction=25,memory=16,router=29
- OW16x2 write_chat x16: extraction=28,memory=16,router=31
- OW16x3 write_chat x16: extraction=28,memory=16,router=31
- OI4 write_interview x4: interview=80
- OI8 write_interview x8: interview=76
- OU8 write_file x8: -
- MI4 write_interview x4: conflict=361,extraction=663,interview=781,summary=1476
- MI8 write_interview x8: conflict=374,extraction=751,interview=789,summary=1838
- MU8 write_file x8: -
- RU1 write_chat x4: extraction=41,memory=4,router=25
- RU2 write_chat x4: extraction=40,memory=4,router=24
- RU3 write_chat x4: extraction=41,memory=4,router=24
- WR1 write_chat x16: extraction=27,memory=15,router=30
- WR2 write_chat x16: extraction=27,memory=16,router=31
- WR3 write_chat x16: extraction=30,memory=16,router=32
- WR4 write_chat x16: extraction=27,memory=16,router=30

### Seeding
| session | target | mode | seeded | secs | rec/s | RSS MB | bucket objects | bucket MB | garage dir MB | queue drain s | missing | leaks | loadavg |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| OS | 1000 | chat | 1000 | 1207.2 | 0.8 | 962.2 | 79943 | - | 1793 | 1648.7 | 0 | 0 | 1.99658203125 |
| OS2 | 1000 | chat | 1000 | 1199.0 | 0.8 | 950.0 | 79928 | - | 1791 | 1591.8 | 0 | 0 | 2.546875 |
| OS3 | 1000 | chat | 1000 | 1179.1 | 0.8 | 925.1 | 81286 | - | 1833 | 1680.0 | 0 | 0 | 2.06689453125 |

### Seed progress (every report)
| session | records | secs | RSS MB | cpu s | bucket objects | bucket MB | queue | loadavg | free GB |
|---|---|---|---|---|---|---|---|---|---|
| OS | 250 | 247.9 | 269.9 | 146.8 | - | - | leased=20,queued=478 | 1.470703125 | 28.6 |
| OS | 500 | 518.7 | 356.8 | 350.8 | - | - | leased=20,queued=978 | 1.3896484375 | 28.4 |
| OS | 750 | 839.0 | 457.4 | 640.7 | - | - | leased=20,queued=1478 | 2.58837890625 | 28.2 |
| OS | 1000 | 1207.2 | 599.0 | 1032.2 | - | - | leased=18,queued=1960 | 2.46923828125 | 28.0 |
| OS2 | 250 | 247.7 | 268.1 | 144.0 | - | - | leased=20,queued=475 | 2.091796875 | 28.6 |
| OS2 | 500 | 538.4 | 357.0 | 365.9 | - | - | leased=20,queued=975 | 2.01513671875 | 28.4 |
| OS2 | 750 | 852.7 | 438.1 | 645.2 | - | - | leased=20,queued=1476 | 2.14990234375 | 28.2 |
| OS2 | 1000 | 1198.9 | 544.7 | 1006.3 | - | - | leased=19,queued=1957 | 2.49462890625 | 28.0 |
| OS3 | 250 | 254.5 | 244.7 | 150.9 | - | - | leased=20,queued=476 | 3.013671875 | 28.6 |
| OS3 | 500 | 529.1 | 323.2 | 357.4 | - | - | leased=20,queued=974 | 1.31787109375 | 28.4 |
| OS3 | 750 | 842.5 | 405.2 | 637.7 | - | - | leased=20,queued=1475 | 2.6630859375 | 28.2 |
| OS3 | 1000 | 1179.1 | 504.8 | 984.6 | - | - | leased=19,queued=1954 | 2.07275390625 | 28.0 |

### Read and mixed levels
| session | records | workload | clients | ok/s | p50 s | p95 s | p99 s | errors | srv CPU % | threads >10% | RSS MB | load |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| OS2 | 997 | search | 8 | 230.75 | 0.0335 | 0.052 | 0.0667 | - | 89.2 | 4/9 | 950.0 | 2.4 |
| OS2 | 997 | search | 64 | 231.76 | 0.2699 | 0.418 | 0.4763 | - | 91.0 | 4/9 | 950.0 | 3.6 |
| OS2 | 997 | search | 256 | 235.19 | 1.0628 | 1.6708 | 1.8915 | - | 91.3 | 4/9 | 950.0 | 4.4 |
| OS2 | 997 | search | 1024 | 209.27 | 4.7753 | 8.2358 | 10.0851 | - | 86.7 | 4/9 | 957.8 | 5.2 |
| OS2 | 997 | open | 8 | 321.75 | 0.0232 | 0.0375 | 0.0511 | {"open:4xx:404":103} | 105.4 | 4/12 | 957.8 | 5.5 |
| OS2 | 997 | open | 64 | 352.21 | 0.1698 | 0.2779 | 0.3854 | {"open:4xx:404":116} | 110.6 | 4/13 | 957.9 | 6.3 |
| OS2 | 997 | open | 256 | 320.85 | 0.7507 | 1.2393 | 1.6829 | {"open:4xx:404":104} | 110.2 | 4/13 | 957.9 | 6.5 |
| OS2 | 997 | open | 1024 | 320.95 | 2.9885 | 5.9922 | 8.2437 | {"open:4xx:404":90} | 101.8 | 4/13 | 957.9 | 7.1 |
| OS2 | 997 | list_files | 8 | 569.93 | 0.0136 | 0.019 | 0.0259 | - | 90.0 | 4/9 | 958.2 | 6.6 |
| OS2 | 997 | list_files | 64 | 593.77 | 0.1066 | 0.1451 | 0.1636 | - | 95.9 | 4/9 | 958.2 | 6.7 |
| OS2 | 997 | list_files | 256 | 592.62 | 0.427 | 0.6075 | 0.6885 | - | 93.8 | 4/9 | 958.2 | 6.7 |
| OS2 | 997 | list_files | 1024 | 556.89 | 1.7351 | 3.1186 | 5.3168 | - | 89.5 | 4/9 | 958.5 | 6.6 |
| OS2 | 997 | ask | 8 | 12.1 | 0.6635 | 0.9501 | 1.0463 | - | 184.9 | 4/12 | 958.7 | 7.0 |
| OS2 | 997 | mix | 256 | 0.5 (all ops) | - | - | - | {"feedback_turn:bad_body":2,"iv_create:4xx:409":4,"iv_start:4xx:409":1,"write_interview:4xx:409":5} | 290.3 | 4/107 | 3398.1 | 5.6 |
| OS2 | 997 | ask | 16 | 15.7 | 0.9977 | 1.4778 | 1.6749 | - | 172.8 | 4/12 | 310.8 | 7.1 |
| OS2 | 997 | ask | 64 | 12.45 | 5.3701 | 8.0996 | 9.2519 | - | 143.5 | 4/8 | 264.7 | 5.5 |
| OS2 | 997 | ask | 256 | 5.3 | 21.6459 | 24.1546 | 24.8891 | - | 128.7 | 4/8 | 294.7 | 5.2 |
| OS3 | 997 | search | 8 | 214.02 | 0.0362 | 0.0566 | 0.0707 | - | 84.7 | 4/9 | 925.1 | 2.1 |
| OS3 | 997 | mix | 256 | 0.4 (all ops) | - | - | - | {"iv_create:4xx:409":6,"write_interview:4xx:409":6} | 358.5 | 4/102 | 3782.4 | 3.0 |

Mixed OS2 (997 records, 256 clients, 60.0 s):
| operation | ok/s | p50 s | p95 s | p99 s | errors |
|---|---|---|---|---|---|
| chat_ask | 0.02 | 35.384 | 35.384 | 35.384 | - |
| feedback_turn | 0.0 | nan | nan | nan | {"bad_body": 2} |
| iv_create | 0.02 | 22.6817 | 22.6817 | 22.6817 | {"4xx:409": 4} |
| iv_start | 0.0 | nan | nan | nan | {"4xx:409": 1} |
| list_files | 0.07 | 0.1219 | 0.1248 | 0.1248 | - |
| open | 0.12 | 0.1339 | 0.2474 | 0.2474 | - |
| search | 0.15 | 0.2371 | 0.3505 | 0.3505 | - |
| thread_create | 0.1 | 43.7006 | 54.8774 | 54.8774 | - |
| write_interview | 0.0 | nan | nan | nan | {"4xx:409": 5} |
missing None, leaks None, queued after load leased=1,queued=1, queue_wait None, ack_to_readable None, work {}

Mixed OS3 (997 records, 256 clients, 60.0 s):
| operation | ok/s | p50 s | p95 s | p99 s | errors |
|---|---|---|---|---|---|
| iv_create | 0.0 | nan | nan | nan | {"4xx:409": 6} |
| list_files | 0.07 | 0.1198 | 0.1399 | 0.1399 | - |
| open | 0.07 | 0.2048 | 0.3995 | 0.3995 | - |
| search | 0.13 | 0.2338 | 0.3624 | 0.3624 | - |
| thread_create | 0.17 | 34.7827 | 59.6748 | 59.6748 | - |
| write_interview | 0.0 | nan | nan | nan | {"4xx:409": 6} |
missing None, leaks None, queued after load None, queue_wait None, ack_to_readable None, work {}

### Restarts
- OW16x1: {"stop_s": 0.1, "graceful": true, "rss_before_mb": 222.5, "seed": 0, "healthz_s": 0.77, "first_search_s": 0.01, "first_search_status": 200, "first_ask_s": 0.53, "first_ask_status": 200, "second_search_s": 0.01, "second_search_status": 200, "since_start_to_first_answer_s": 1.32, "rss_after_mb": 187.5, "loadavg": 1.43994140625}
- OW16x2: {"stop_s": 0.1, "graceful": true, "rss_before_mb": 208.9, "seed": 0, "healthz_s": 1.02, "first_search_s": 0.01, "first_search_status": 200, "first_ask_s": 0.05, "first_ask_status": 200, "second_search_s": 0.01, "second_search_status": 200, "since_start_to_first_answer_s": 1.08, "rss_after_mb": 146.5, "loadavg": 1.01220703125}
- OW16x3: {"stop_s": 0.1, "graceful": true, "rss_before_mb": 223.8, "seed": 0, "healthz_s": 1.01, "first_search_s": 0.01, "first_search_status": 200, "first_ask_s": 0.05, "first_ask_status": 200, "second_search_s": 0.01, "second_search_status": 200, "since_start_to_first_answer_s": 1.08, "rss_after_mb": 145.3, "loadavg": 1.34228515625}
- OS2: {"stop_s": 0.6, "graceful": true, "rss_before_mb": 958.7, "seed": 997, "healthz_s": 4.28, "first_search_s": 0.08, "first_search_status": 200, "first_ask_s": 0.23, "first_ask_status": 200, "second_search_s": 0.01, "second_search_status": 200, "since_start_to_first_answer_s": 4.61, "rss_after_mb": 243.8, "loadavg": 6.044921875}
- OS2: {"stop_s": 28.0, "graceful": true, "rss_before_mb": 3415.3, "seed": 997, "healthz_s": 7.31, "first_search_s": 0.1, "first_search_status": 200, "first_ask_s": 0.24, "first_ask_status": 200, "second_search_s": 0.01, "second_search_status": 200, "since_start_to_first_answer_s": 7.66, "rss_after_mb": 310.3, "loadavg": 7.126953125}
- OS2: {"stop_s": 0.1, "graceful": true, "rss_before_mb": 310.8, "seed": 997, "healthz_s": 4.03, "first_search_s": 0.1, "first_search_status": 200, "first_ask_s": 0.26, "first_ask_status": 200, "second_search_s": 0.02, "second_search_status": 200, "since_start_to_first_answer_s": 4.41, "rss_after_mb": 252.5, "loadavg": 5.484375}
- OS2: {"stop_s": 0.1, "graceful": true, "rss_before_mb": 264.7, "seed": 997, "healthz_s": 4.28, "first_search_s": 0.1, "first_search_status": 200, "first_ask_s": 0.25, "first_ask_status": 200, "second_search_s": 0.02, "second_search_status": 200, "since_start_to_first_answer_s": 4.66, "rss_after_mb": 247.6, "loadavg": 5.19970703125}
- RU1: {"stop_s": 20.8, "graceful": true, "rss_before_mb": 182.6, "seed": 0, "healthz_s": 0.77, "first_search_s": 0.01, "first_search_status": 200, "first_ask_s": 0.05, "first_ask_status": 200, "second_search_s": 0.01, "second_search_status": 200, "since_start_to_first_answer_s": 0.83, "rss_after_mb": 127.8, "loadavg": 1.12353515625}
- RU2: {"stop_s": 17.9, "graceful": true, "rss_before_mb": 183.0, "seed": 0, "healthz_s": 0.77, "first_search_s": 0.01, "first_search_status": 200, "first_ask_s": 0.05, "first_ask_status": 200, "second_search_s": 0.01, "second_search_status": 200, "since_start_to_first_answer_s": 0.84, "rss_after_mb": 127.6, "loadavg": 1.03515625}
- RU3: {"stop_s": 16.9, "graceful": true, "rss_before_mb": 184.7, "seed": 0, "healthz_s": 0.77, "first_search_s": 0.01, "first_search_status": 200, "first_ask_s": 0.04, "first_ask_status": 200, "second_search_s": 0.01, "second_search_status": 200, "since_start_to_first_answer_s": 0.82, "rss_after_mb": 126.9, "loadavg": 1.38232421875}
- WR1: {"stop_s": 0.1, "graceful": true, "rss_before_mb": 251.0, "seed": 0, "healthz_s": 1.75, "first_search_s": 0.01, "first_search_status": 200, "first_ask_s": 0.41, "first_ask_status": 200, "second_search_s": 0.01, "second_search_status": 200, "since_start_to_first_answer_s": 2.18, "rss_after_mb": 174.5, "loadavg": 1.548828125}
- WR2: {"stop_s": 0.1, "graceful": true, "rss_before_mb": 213.5, "seed": 0, "healthz_s": 0.77, "first_search_s": 0.01, "first_search_status": 200, "first_ask_s": 0.08, "first_ask_status": 200, "second_search_s": 0.01, "second_search_status": 200, "since_start_to_first_answer_s": 0.87, "rss_after_mb": 129.8, "loadavg": 1.88671875}
- WR3: {"stop_s": 0.1, "graceful": true, "rss_before_mb": 210.9, "seed": 0, "healthz_s": 0.77, "first_search_s": 0.01, "first_search_status": 200, "first_ask_s": 0.53, "first_ask_status": 200, "second_search_s": 0.01, "second_search_status": 200, "since_start_to_first_answer_s": 1.31, "rss_after_mb": 175.0, "loadavg": 1.591796875}
- WR4: {"stop_s": 0.1, "graceful": true, "rss_before_mb": 211.0, "seed": 0, "healthz_s": 0.77, "first_search_s": 0.01, "first_search_status": 200, "first_ask_s": 0.58, "first_ask_status": 200, "second_search_s": 0.01, "second_search_status": 200, "since_start_to_first_answer_s": 1.36, "rss_after_mb": 173.4, "loadavg": 1.5927734375}

### Guards and other events
- OW1: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:05:50"}
- OW1: {"event": "end", "rss_mb": 210.1, "data_mb": 27, "bucket_objects": 2100, "garage_dir_mb": 27, "t": "06:06:30"}
- OW8: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:06:34"}
- OW8: {"event": "end", "rss_mb": 229.8, "data_mb": 43, "bucket_objects": 3214, "garage_dir_mb": 42, "t": "06:07:41"}
- OW64: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:07:46"}
- OW64: {"event": "end", "rss_mb": 215.6, "data_mb": 27, "bucket_objects": 1950, "garage_dir_mb": 25, "t": "06:08:26"}
- OW256: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:08:30"}
- OW256: {"event": "end", "rss_mb": 217.4, "data_mb": 22, "bucket_objects": 1595, "garage_dir_mb": 21, "t": "06:09:11"}
- OW1c1: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:09:16"}
- OW1c1: {"event": "end", "rss_mb": 215.9, "data_mb": 27, "bucket_objects": 2100, "garage_dir_mb": 27, "t": "06:09:56"}
- OW8c1: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:10:02"}
- OW8c1: {"event": "end", "rss_mb": 268.2, "data_mb": 27, "bucket_objects": 2067, "garage_dir_mb": 26, "t": "06:12:45"}
- OW64c1: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:12:49"}
- OW64c1: {"event": "end", "rss_mb": 215.9, "data_mb": 28, "bucket_objects": 1970, "garage_dir_mb": 25, "t": "06:13:29"}
- OW256c1: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:13:33"}
- OW256c1: {"event": "end", "rss_mb": 227.7, "data_mb": 22, "bucket_objects": 1624, "garage_dir_mb": 21, "t": "06:14:13"}
- MW1: {"event": "end", "rss_mb": 367.7, "data_mb": 1, "t": "06:14:39"}
- MW8: {"event": "end", "rss_mb": 1028.6, "data_mb": 1, "t": "06:15:52"}
- MW64: {"event": "end", "rss_mb": 732.2, "data_mb": 1, "t": "06:16:47"}
- MW256: {"event": "end", "rss_mb": 1460.8, "data_mb": 1, "t": "06:18:44"}
- MW1c1: {"event": "end", "rss_mb": 369.9, "data_mb": 1, "t": "06:19:12"}
- MW8c1: {"event": "end", "rss_mb": 1495.6, "data_mb": 1, "t": "06:23:14"}
- MW64c1: {"event": "end", "rss_mb": 952.0, "data_mb": 1, "t": "06:25:04"}
- MW256c1: {"event": "end", "rss_mb": 1980.5, "data_mb": 1, "t": "06:30:19"}
- OW4: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:46:35"}
- OW4: {"event": "end", "rss_mb": 225.5, "data_mb": 42, "bucket_objects": 3182, "garage_dir_mb": 41, "t": "06:47:42"}
- OW16: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:47:48"}
- OW16: {"event": "end", "rss_mb": 250.6, "data_mb": 27, "bucket_objects": 2011, "garage_dir_mb": 26, "t": "06:50:20"}
- OW32: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:50:25"}
- OW32: {"event": "end", "rss_mb": 216.2, "data_mb": 28, "bucket_objects": 2008, "garage_dir_mb": 26, "t": "06:51:06"}
- OW64L: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:51:11"}
- OW64L: {"event": "end", "rss_mb": 290.9, "data_mb": 137, "bucket_objects": 7964, "garage_dir_mb": 102, "t": "06:54:38"}
- OW256L: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:54:47"}
- OW256L: {"event": "end", "rss_mb": 267.4, "data_mb": 94, "bucket_objects": 5556, "garage_dir_mb": 72, "t": "06:57:44"}
- OW8c1r2: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:39:55"}
- OW8c1r2: {"event": "end", "rss_mb": 240.9, "data_mb": 71, "bucket_objects": 5473, "garage_dir_mb": 70, "t": "06:41:46"}
- OW8r2: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:41:50"}
- OW8r2: {"event": "end", "rss_mb": 213.5, "data_mb": 43, "bucket_objects": 3216, "garage_dir_mb": 42, "t": "06:42:54"}
- OW8c1r3: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:42:59"}
- OW8c1r3: {"event": "end", "rss_mb": 272.0, "data_mb": 27, "bucket_objects": 2067, "garage_dir_mb": 26, "t": "06:45:33"}
- OW16x1: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:58:09"}
- OW16x1: {"event": "snapshot", "seed": 0, "rss_mb": 222.5, "loadavg": 1.43994140625, "free_gb": 28.7, "cpu_s": 21.0, "jobs": null, "bucket_objects": 2710, "garage_dir_mb": 35, "t": "06:59:08"}
- OW16x1: {"event": "snapshot", "seed": 0, "rss_mb": 187.5, "loadavg": 1.43994140625, "free_gb": 28.7, "cpu_s": 0.6, "jobs": null, "bucket_objects": 2725, "garage_dir_mb": 35, "t": "06:59:10"}
- OW16x1: {"event": "end", "rss_mb": 187.5, "data_mb": 36, "bucket_objects": 2725, "garage_dir_mb": 35, "t": "06:59:10"}
- OW16x2: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:59:17"}
- OW16x2: {"event": "snapshot", "seed": 0, "rss_mb": 208.9, "loadavg": 1.013671875, "free_gb": 28.7, "cpu_s": 20.9, "jobs": null, "bucket_objects": 2788, "garage_dir_mb": 36, "t": "07:00:16"}
- OW16x2: {"event": "snapshot", "seed": 0, "rss_mb": 146.5, "loadavg": 1.01220703125, "free_gb": 28.7, "cpu_s": 0.3, "jobs": "queued=1", "bucket_objects": 2788, "garage_dir_mb": 36, "t": "07:00:18"}
- OW16x2: {"event": "end", "rss_mb": 146.6, "data_mb": 37, "bucket_objects": 2788, "garage_dir_mb": 36, "t": "07:00:18"}
- OW16x3: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "07:00:23"}
- OW16x3: {"event": "snapshot", "seed": 0, "rss_mb": 223.8, "loadavg": 1.45947265625, "free_gb": 28.7, "cpu_s": 20.7, "jobs": null, "bucket_objects": 2788, "garage_dir_mb": 36, "t": "07:01:22"}
- OW16x3: {"event": "snapshot", "seed": 0, "rss_mb": 145.3, "loadavg": 1.34228515625, "free_gb": 28.7, "cpu_s": 0.3, "jobs": "queued=1", "bucket_objects": 2788, "garage_dir_mb": 36, "t": "07:01:24"}
- OW16x3: {"event": "end", "rss_mb": 145.3, "data_mb": 37, "bucket_objects": 2788, "garage_dir_mb": 36, "t": "07:01:25"}
- OI4: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:30:38"}
- OI4: {"event": "end", "rss_mb": 207.4, "data_mb": 23, "bucket_objects": 1805, "garage_dir_mb": 23, "t": "06:31:10"}
- OI8: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:31:14"}
- OI8: {"event": "end", "rss_mb": 205.5, "data_mb": 23, "bucket_objects": 1739, "garage_dir_mb": 23, "t": "06:31:46"}
- OU8: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "06:31:50"}
- OU8: {"event": "end", "rss_mb": 211.5, "data_mb": 27, "bucket_objects": 2058, "garage_dir_mb": 26, "t": "06:32:30"}
- MI4: {"event": "end", "rss_mb": 431.7, "data_mb": 1, "t": "06:32:56"}
- MI8: {"event": "end", "rss_mb": 462.8, "data_mb": 1, "t": "06:33:22"}
- MU8: {"event": "end", "rss_mb": 2841.9, "data_mb": 1, "t": "06:34:11"}
- OS: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "07:02:21"}
- OS2: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "08:30:44"}
- OS2: {"event": "snapshot", "seed": 997, "rss_mb": 950.0, "loadavg": 2.4228515625, "free_gb": 26.9, "cpu_s": 2903.4, "jobs": null, "bucket_objects": 79928, "garage_dir_mb": 1791, "engine_commits_main_manifest_versions": 5018, "t": "09:17:55"}
- OS2: {"event": "snapshot", "seed": 997, "rss_mb": 958.7, "loadavg": 6.5712890625, "free_gb": 26.9, "cpu_s": 3246.4, "jobs": null, "bucket_objects": 79928, "garage_dir_mb": 1791, "engine_commits_main_manifest_versions": 5018, "t": "09:23:27"}
- OS2: {"event": "snapshot", "seed": 997, "rss_mb": 243.8, "loadavg": 6.044921875, "free_gb": 26.9, "cpu_s": 4.4, "jobs": "queued=1", "bucket_objects": 79928, "garage_dir_mb": 1791, "engine_commits_main_manifest_versions": 5018, "t": "09:23:35"}
- OS2: {"event": "snapshot", "seed": 997, "rss_mb": 3398.1, "loadavg": 9.09912109375, "free_gb": 26.9, "cpu_s": 185.2, "jobs": "leased=1,queued=1", "bucket_objects": 80058, "garage_dir_mb": 1795, "engine_commits_main_manifest_versions": 5027, "t": "09:24:41"}
- OS2: {"event": "snapshot", "seed": 997, "rss_mb": 310.8, "loadavg": 6.2998046875, "free_gb": 26.9, "cpu_s": 52.9, "jobs": null, "bucket_objects": 80064, "garage_dir_mb": 1795, "engine_commits_main_manifest_versions": 5027, "t": "09:25:45"}
- OS2: {"event": "snapshot", "seed": 997, "rss_mb": 264.7, "loadavg": 5.1298828125, "free_gb": 26.9, "cpu_s": 39.9, "jobs": null, "bucket_objects": 80064, "garage_dir_mb": 1795, "engine_commits_main_manifest_versions": 5027, "t": "09:26:17"}
- OS2: {"event": "snapshot", "seed": 997, "rss_mb": 294.7, "loadavg": 5.07470703125, "free_gb": 26.9, "cpu_s": 37.2, "jobs": null, "bucket_objects": 80064, "garage_dir_mb": 1795, "engine_commits_main_manifest_versions": 5027, "t": "09:26:50"}
- OS2: {"event": "end", "rss_mb": 294.8, "data_mb": 1813, "bucket_objects": 80064, "garage_dir_mb": 1795, "t": "09:26:52"}
- OS3: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "09:43:24"}
- OS3: {"event": "snapshot", "seed": 997, "rss_mb": 925.1, "loadavg": 2.06689453125, "free_gb": 26.8, "cpu_s": 2998.4, "jobs": null, "bucket_objects": 81286, "garage_dir_mb": 1833, "engine_commits_main_manifest_versions": 5105, "t": "10:31:46"}
- OS3: {"event": "snapshot", "seed": 997, "rss_mb": 925.1, "loadavg": 3.0185546875, "free_gb": 26.8, "cpu_s": 3008.8, "jobs": null, "bucket_objects": 81286, "garage_dir_mb": 1833, "engine_commits_main_manifest_versions": 5105, "t": "10:31:59"}
- OS3: {"event": "snapshot", "seed": 997, "rss_mb": 3629.6, "loadavg": 7.5673828125, "free_gb": 26.8, "cpu_s": 3569.3, "jobs": null, "bucket_objects": 81445, "garage_dir_mb": 1838, "engine_commits_main_manifest_versions": 5116, "t": "10:34:53"}
- OS3: {"event": "end", "rss_mb": 3629.6, "data_mb": 1856, "bucket_objects": 81445, "garage_dir_mb": 1838, "t": "10:34:55"}
- RU1: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "10:37:18"}
- RU1: {"event": "end", "rss_mb": 129.3, "data_mb": 30, "bucket_objects": 2373, "garage_dir_mb": 30, "t": "10:38:10"}
- RU2: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "10:38:14"}
- RU2: {"event": "end", "rss_mb": 128.8, "data_mb": 28, "bucket_objects": 2205, "garage_dir_mb": 28, "t": "10:39:04"}
- RU3: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "10:39:08"}
- RU3: {"event": "end", "rss_mb": 128.1, "data_mb": 28, "bucket_objects": 2175, "garage_dir_mb": 28, "t": "10:39:56"}
- WR1: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "10:40:00"}
- WR1: {"event": "end", "rss_mb": 190.4, "data_mb": 34, "bucket_objects": 2572, "garage_dir_mb": 33, "t": "10:42:48"}
- WR2: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "10:42:53"}
- WR2: {"event": "end", "rss_mb": 130.5, "data_mb": 37, "bucket_objects": 2788, "garage_dir_mb": 36, "t": "10:44:01"}
- WR3: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "10:44:06"}
- WR3: {"event": "end", "rss_mb": 175.6, "data_mb": 39, "bucket_objects": 2880, "garage_dir_mb": 37, "t": "10:45:13"}
- WR4: {"event": "garage", "image": "dxflrs/garage:v1.0.1", "conditional_write_probe": "  ok   PUT If-None-Match:* on a new key: HTTP 200 (want 200)\n  FAIL PUT If-None-Match:* on an existing key: HTTP 200 (want 412)\n  FAIL PUT If-Match with a stale ETag: HTTP 200 (want 412)\n  ok   PUT If-Match with the current ETag: HTTP 200 (want 200)\n  ok   GET after the conditional update: HTTP 200 (want 200)\n  info DELETE of an absent key: HTTP 204 (AWS S3 answers 204)\n  info DeleteObjects with an absent key: HTTP 200, <Error> NoSuchKey (AWS S3 reports it under <Deleted>)\n", "unconditional_pointer": true, "bucket_objects": 54, "garage_dir_mb": 5, "t": "10:45:18"}
- WR4: {"event": "end", "rss_mb": 173.5, "data_mb": 37, "bucket_objects": 2772, "garage_dir_mb": 36, "t": "10:46:21"}
