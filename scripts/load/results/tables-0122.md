### Write levels
| session | server | store | env | workload | clients | acked | per s | p50 s | p95 s | errors | work | queued after load | queued0 s | idle s | ack to readable p50/p95/max s (n, >60 s) | missing | leaks | dead | load |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| PW1 | pgstore | postgres | {} | write_chat | 1 | 62 | 3.1 | 0.3118 | 0.3957 | - | {"chat:stored":62} | None | 0.0 | 0.0 | 0.6/1.1/1.1 (17, 0) | 0 | 0 | 0 | 6.3 |
| PW8 | pgstore | postgres | {} | write_chat | 8 | 249 | 12.45 | 0.3359 | 1.7145 | - | {"chat:accepted":249} | leased=7,queued=580 | 29.3 | 29.3 | 27.1/32.0/32.5 (62, 0) | 0 | 0 | 0 | 6.2 |
| PW64 | pgstore | postgres | {} | write_chat | 64 | 122 | 6.1 | 6.9057 | 10.8639 | {"chat_ask:sse_error:head_moved":24,"write_chat:sse_error:head_moved":24} | {"chat:accepted":122} | leased=1,queued=219 | 8.4 | 9.5 | 15.2/18.2/18.5 (28, 0) | 0 | 0 | 0 | 5.8 |
| PW256 | pgstore | postgres | {} | write_chat | 256 | 0 | 0.0 | nan | nan | {"chat_ask:sse_error:head_moved":31,"client:exception:RuntimeError":151,"thread_create:5xx:503":151,"write_chat:sse_error:head_moved":31} | {} | leased=1,queued=1 | - | - | -/-/- (-, -) | - | - | 0 | 5.6 |
| PW64L | pgstore | postgres | {} | write_chat | 64 | 417 | 3.48 | 6.7135 | 20.0154 | {"chat_ask:sse_error:head_moved":207,"write_chat:sse_error:head_moved":207} | {"chat:accepted":417} | leased=8,queued=773 | 54.9 | 54.9 | 125.3/129.0/129.6 (60, 60) | 0 | 0 | 0 | 6.0 |
| PW256L | pgstore | postgres | {} | write_chat | 256 | 14 | 0.12 | 46.9701 | 85.7781 | {"chat_ask:sse_error:head_moved":416,"client:exception:RuntimeError":200,"thread_create:5xx:503":200,"write_chat:sse_error:head_moved":416} | {"chat:accepted":14} | leased=2,queued=118 | 4.2 | 4.2 | 19.5/28.3/28.3 (3, 0) | 0 | 0 | 0 | 5.7 |
| PW1 | pgstore | postgres | {} | write_chat | 1 | 76 | 3.8 | 0.244 | 0.3842 | - | {"chat:stored":76} | None | 0.0 | 0.0 | 0.5/0.9/1.1 (21, 0) | 0 | 0 | 0 | 5.0 |
| PW8 | pgstore | postgres | {} | write_chat | 8 | 305 | 15.25 | 0.3135 | 1.0944 | {"chat_ask:sse_error:head_moved":1,"write_chat:sse_error:head_moved":1} | {"chat:accepted":305} | leased=7,queued=734 | 35.3 | 35.3 | 27.4/32.5/33.6 (61, 0) | 0 | 0 | 0 | 4.0 |
| PW64 | pgstore | postgres | {} | write_chat | 64 | 143 | 7.15 | 5.5382 | 8.7352 | {"chat_ask:sse_error:head_moved":39,"write_chat:sse_error:head_moved":39} | {"chat:accepted":143} | leased=15,queued=237 | 9.4 | 9.4 | 16.1/18.8/19.0 (34, 0) | 0 | 0 | 0 | 4.2 |
| PW256 | pgstore | postgres | {} | write_chat | 256 | 0 | 0.0 | nan | nan | {"chat_ask:sse_error:head_moved":29,"client:exception:RuntimeError":152,"thread_create:5xx:503":152,"write_chat:sse_error:head_moved":29} | {} | leased=1,queued=1 | - | - | -/-/- (-, -) | - | - | 0 | 6.8 |
| PW64L | pgstore | postgres | {} | write_chat | 64 | 437 | 3.64 | 8.0194 | 15.3805 | {"chat_ask:sse_error:head_moved":223,"write_chat:sse_error:head_moved":223} | {"chat:accepted":437} | leased=7,queued=815 | 54.2 | 54.2 | 105.8/119.8/120.3 (60, 60) | 0 | 0 | 0 | 7.4 |
| PW256L | pgstore | postgres | {} | write_chat | 256 | 6 | 0.05 | 77.0088 | 86.3254 | {"chat_ask:sse_error:head_moved":411,"client:exception:RuntimeError":203,"thread_create:5xx:503":203,"write_chat:sse_error:head_moved":411} | {"chat:accepted":6} | leased=1,queued=92 | 3.2 | 3.2 | 4.8/4.8/4.8 (1, 0) | 0 | 0 | 0 | 7.2 |
| PX8 | pgstore | postgres | {} | write_chat | 8 | 300 | 15.0 | 0.2975 | 1.3598 | - | {"chat:accepted":300} | leased=7,queued=715 | 31.3 | 31.3 | 27.3/30.6/31.3 (62, 0) | 0 | 0 | 0 | 4.8 |
| PX64 | pgstore | postgres | {} | write_chat | 64 | 122 | 6.06 | 6.5778 | 10.2475 | {"chat_ask:sse_error:head_moved":25,"write_chat:sse_error:head_moved":25} | {"chat:accepted":122} | leased=1,queued=210 | 9.5 | 9.5 | 16.1/19.2/19.7 (29, 0) | 0 | 0 | 0 | 4.1 |
| PX256 | pgstore | postgres | {} | write_chat | 256 | 0 | 0.0 | nan | nan | {"chat_ask:sse_error:head_moved":18,"client:exception:RuntimeError":151,"thread_create:5xx:503":151,"write_chat:sse_error:head_moved":18} | {} | leased=1,queued=2 | - | - | -/-/- (-, -) | - | - | 0 | 5.6 |
| PX8p | pgstore | postgres | {} | write_chat | 8 | 278 | 13.9 | 0.3373 | 1.2534 | - | {"chat:accepted":278} | leased=11,queued=632 | 27.3 | 27.3 | 24.5/26.9/27.5 (61, 0) | 0 | 0 | 0 | 5.7 |
| PW1 | pgstore | postgres | {} | write_chat | 1 | 89 | 4.45 | 0.2226 | 0.3669 | - | {"chat:stored":89} | None | 0.0 | 0.0 | 0.4/1.0/1.0 (25, 0) | 0 | 0 | 0 | 1.0 |
| PW8 | pgstore | postgres | {} | write_chat | 8 | 308 | 15.4 | 0.2693 | 1.6192 | - | {"chat:accepted":308} | leased=20,queued=713 | 24.8 | 24.8 | 24.7/26.0/26.8 (65, 0) | 0 | 0 | 0 | 0.9 |
| PW64 | pgstore | postgres | {} | write_chat | 64 | 155 | 7.75 | 5.3512 | 8.3158 | {"chat_ask:sse_error:head_moved":50,"write_chat:sse_error:head_moved":50} | {"chat:accepted":155} | leased=20,queued=241 | 11.5 | 11.5 | 16.6/19.7/20.0 (37, 0) | 0 | 0 | 0 | 1.9 |
| PW256 | pgstore | postgres | {} | write_chat | 256 | 0 | 0.0 | nan | nan | {"chat_ask:sse_error:head_moved":63,"client:exception:RuntimeError":152,"thread_create:5xx:503":152,"write_chat:sse_error:head_moved":63} | {} | queued=1 | - | - | -/-/- (-, -) | - | - | 0 | 3.6 |
| PW64L | pgstore | postgres | {} | write_chat | 64 | 542 | 4.52 | 5.9305 | 14.4839 | {"chat_ask:sse_error:head_moved":270,"write_chat:sse_error:head_moved":270} | {"chat:accepted":542} | leased=20,queued=1011 | 60.2 | 60.2 | 119.9/123.5/123.8 (60, 60) | 0 | 0 | 0 | 4.1 |
| PW256L | pgstore | postgres | {} | write_chat | 256 | 19 | 0.16 | 43.9053 | 94.1435 | {"chat_ask:sse_error:head_moved":438,"client:exception:RuntimeError":201,"thread_create:5xx:503":201,"write_chat:sse_error:head_moved":438} | {"chat:accepted":19} | leased=1,queued=185 | 3.2 | 3.2 | 18.7/37.1/37.1 (4, 0) | 0 | 0 | 0 | 2.6 |
| PL8 | pgstore | postgres | {} | write_chat | 8 | 86 | 2.87 | 1.084 | 2.0773 | - | {"chat:accepted":86} | leased=18,queued=164 | 157.2 | 158.2 | 91.4/145.0/153.3 (21, 17) | 0 | 0 | 0 | 2.4 |
| PL64 | pgstore | postgres | {} | write_chat | 64 | 216 | 7.2 | 8.9516 | 9.0684 | - | {"chat:accepted":216} | leased=15,queued=437 | 426.4 | 427.4 | 182.8/328.1/362.4 (53, 50) | 0 | 0 | 0 | 0.3 |
| PI4 | pgstore | postgres | {} | write_interview | 4 | 100 | 5.0 | 0.828 | 1.1518 | - | {"interview_complete:200:done":100} | leased=1,queued=1 | 1.1 | 1.1 | None/None/None (0, 0) | 0 | 0 | 0 | 5.0 |
| PI8 | pgstore | postgres | {} | write_interview | 8 | 93 | 4.65 | 1.6476 | 3.1658 | - | {"interview_complete:200:done":93} | leased=1,queued=5 | 2.1 | 2.1 | None/None/None (0, 0) | 0 | 0 | 0 | 4.3 |
| PI16 | pgstore | postgres | {} | write_interview | 16 | 50 | 2.5 | 6.6134 | 7.4921 | - | {"interview_complete:200:done":50} | leased=1,queued=12 | 3.1 | 3.1 | None/None/None (0, 0) | 0 | 0 | 0 | 4.9 |
| PU8 | pgstore | postgres | {} | write_file | 8 | 830 | 41.5 | 0.1548 | 0.3258 | - | {"file:accepted":830} | leased=1,queued=762 | 24.0 | 24.0 | None/None/None (0, 0) | 0 | 0 | 0 | 6.0 |
| PI4 | pgstore | postgres | {} | write_interview | 4 | 95 | 4.75 | 0.7966 | 1.29 | - | {"interview_complete:200:done":95} | leased=1,queued=1 | 1.1 | 1.1 | None/None/None (0, 0) | 0 | 0 | 0 | 6.9 |
| PI8 | pgstore | postgres | {} | write_interview | 8 | 101 | 5.05 | 1.5746 | 2.1326 | - | {"interview_complete:200:done":101} | leased=1,queued=4 | 1.1 | 1.1 | None/None/None (0, 0) | 0 | 0 | 0 | 4.9 |
| PI16 | pgstore | postgres | {} | write_interview | 16 | 101 | 5.05 | 2.8766 | 4.1349 | - | {"interview_complete:200:done":101} | leased=1,queued=14 | 3.1 | 3.1 | None/None/None (0, 0) | 0 | 0 | 0 | 3.6 |
| PU8 | pgstore | postgres | {} | write_file | 8 | 922 | 46.1 | 0.1412 | 0.2702 | - | {"file:accepted":922} | queued=911 | 24.9 | 24.9 | None/None/None (0, 0) | 0 | 0 | 0 | 3.3 |
| PT64 | pgstore | postgres | {} | write_chat (split over 2 servers) | 64 | 146 | 7.3 | 5.7857 | 10.7444 | {"chat_ask:sse_error:head_moved":19,"write_chat:sse_error:head_moved":19} | {"chat:accepted":146} | leased=2,queued=280 | 11.7 | 11.7 | 16.7/21.4/21.7 (35, 0) | 0 | 0 | 0 | 6.4 |
| PT64L | pgstore | postgres | {} | write_chat (split over 2 servers) | 64 | 543 | 4.52 | 6.9482 | 16.387 | {"chat_ask:sse_error:head_moved":167,"chat_ask:timeout":1,"write_chat:sse_error:head_moved":167,"write_chat:timeout":1} | {"chat:accepted":543} | leased=39,queued=985 | 46.3 | 46.3 | 115.3/120.6/122.0 (60, 60) | 0 | 0 | 0 | 9.9 |
| PT64 | pgstore | postgres | {} | write_chat (split over 2 servers) | 64 | 213 | 10.63 | 3.4963 | 6.579 | {"chat_ask:sse_error:head_moved":48,"write_chat:sse_error:head_moved":48} | {"chat:accepted":213} | leased=38,queued=347 | 9.4 | 9.4 | 15.8/20.8/22.0 (51, 0) | 0 | 0 | 0 | 6.7 |
| PT64L | pgstore | postgres | {} | write_chat (split over 2 servers) | 64 | 666 | 5.55 | 4.9403 | 13.8009 | {"chat_ask:sse_error:head_moved":245,"chat_ask:timeout":1,"write_chat:sse_error:head_moved":245,"write_chat:timeout":1} | {"chat:accepted":666} | leased=28,queued=1225 | 49.1 | 50.1 | 123.2/126.3/126.7 (62, 61) | 0 | 0 | 0 | 6.6 |
| S1 | pgstore | postgres | {} | write_chat | 4 | 31 | 2.58 | 1.1217 | 1.7297 | - | {"chat:accepted":31} | leased=2,queued=65 | - | - | -/-/- (-, -) | - | - | 0 | 7.7 |
| S1 | pgstore | postgres | {} | write_chat | 8 | 41 | 1.63 | 3.5949 | 6.3934 | - | {"chat:accepted":41} | leased=2,queued=82 | 70.5 | 70.5 | 34.8/54.1/54.1 (9, 0) | 0 | 0 | 0 | 6.9 |
| S1 | pgstore | postgres | {} | write_chat | 64 | 0 | 0 | - | - | - | {} | leased=1 | - | - | -/-/- (-, -) | - | - | 0 | 2.7 |
| S1 | pgstore | postgres | {} | write_chat | 1 | 2 | 0.1 | 10.6337 | 10.6337 | - | {"chat:stored":2} | leased=1 | 0.0 | 9.3 | None/None/None (0, 0) | 0 | 0 | 0 | 2.1 |
| S1 | pgstore | postgres | {} | write_chat | 8 | 39 | 1.95 | 2.1899 | 6.821 | - | {"chat:accepted":39} | leased=2,queued=79 | 63.1 | 63.1 | 29.9/48.5/48.5 (9, 0) | 0 | 0 | 0 | 1.6 |
| S1 | pgstore | postgres | {} | write_chat | 64 | 0 | 0 | - | - | - | {} | None | - | - | -/-/- (-, -) | - | - | 0 | 1.7 |
| S1 | pgstore | postgres | {} | write_chat | 1 | 3 | 0.1 | 9.1924 | 9.4212 | - | {"chat:stored":3} | leased=1 | 0.0 | 4.2 | None/None/None (0, 0) | 0 | 0 | 0 | 2.6 |
| S1 | pgstore | postgres | {} | write_chat | 1 | 3 | 0.1 | 8.8836 | 9.0909 | - | {"chat:stored":3} | leased=1 | 0.0 | 4.2 | None/None/None (0, 0) | 0 | 0 | 0 | 1.8 |

Model calls by purpose during the level window:
- PW1 write_chat x1: conflict=70,extraction=71,memory=71,router=71,summary=413
- PW8 write_chat x8: conflict=28,extraction=247,memory=8,router=308,summary=1562
- PW64 write_chat x64: extraction=99,memory=36,router=207
- PW256 write_chat x256: memory=2,router=175
- PW64L write_chat x64: conflict=23,extraction=147,memory=53,router=686,summary=30
- PW256L write_chat x256: extraction=38,memory=107,router=683
- PW1 write_chat x1: conflict=90,extraction=91,memory=91,router=91,summary=455
- PW8 write_chat x8: conflict=37,extraction=408,memory=8,router=386,summary=1527
- PW64 write_chat x64: extraction=24,memory=50,router=246
- PW256 write_chat x256: memory=3,router=172
- PW64L write_chat x64: conflict=22,extraction=172,memory=52,router=722,summary=42
- PW256L write_chat x256: extraction=32,memory=127,router=670
- PX8 write_chat x8: conflict=35,extraction=378,memory=8,router=376,summary=1497
- PX64 write_chat x64: extraction=81,memory=51,router=210
- PX256 write_chat x256: memory=5,router=147
- PX8p write_chat x8: conflict=84,extraction=260,memory=8,router=335,summary=1430
- PW1 write_chat x1: conflict=105,extraction=106,memory=107,router=107,summary=447
- PW8 write_chat x8: conflict=90,extraction=399,memory=27,router=396,summary=2079
- PW64 write_chat x64: extraction=105,memory=56,router=265
- PW256 write_chat x256: memory=2,router=245
- PW64L write_chat x64: conflict=9,extraction=298,memory=59,router=874,summary=6
- PW256L write_chat x256: extraction=83,memory=70,router=713
- PL8 write_chat x8: extraction=25,memory=6,router=101,summary=122
- PL64 write_chat x64: extraction=24,memory=2,router=238
- PI4 write_interview x4: conflict=164,extraction=238,interview=343,summary=410
- PI8 write_interview x8: conflict=148,extraction=217,interview=360,summary=398
- PI16 write_interview x16: conflict=74,extraction=104,interview=252,summary=294
- PU8 write_file x8: -
- PI4 write_interview x4: conflict=150,extraction=228,interview=329,summary=400
- PI8 write_interview x8: conflict=182,extraction=248,interview=429,summary=412
- PI16 write_interview x16: conflict=169,extraction=222,interview=473,summary=410
- PU8 write_file x8: -
- PT64 write_chat x64: extraction=200,memory=26,router=227
- PT64L write_chat x64: conflict=23,extraction=612,memory=67,router=773,summary=12
- PT64 write_chat x64: extraction=220,memory=65,router=324
- PT64L write_chat x64: conflict=107,extraction=552,memory=71,router=974,summary=381
- S1 write_chat x4: extraction=35,memory=4,router=37,summary=1
- S1 write_chat x8: answer=8,extraction=33,memory=5,router=49
- S1 write_chat x64: memory=2,router=3
- S1 write_chat x1: conflict=2,extraction=3,memory=3,router=3,summary=4
- S1 write_chat x8: extraction=36,memory=2,router=46
- S1 write_chat x64: memory=2,router=2
- S1 write_chat x1: conflict=4,extraction=4,memory=4,router=4,summary=6
- S1 write_chat x1: conflict=4,extraction=4,memory=4,router=4,summary=6

### Seeding
| session | target | mode | seeded | secs | rec/s | RSS MB | database MB | queue drain s | missing | leaks | loadavg |
|---|---|---|---|---|---|---|---|---|---|---|---|
| S1 | 1000 | chat | 1000 | 185.2 | 5.4 | 203.0 | 34 | 128.5 | 0 | 0 | 5.7685546875 |
| S1 | 10000 | chat | 5012 | 3004.2 | 1.7 | 1070.0 | 162 | 4262.4 | 0 | 0 | 3.2099609375 |
| S1 | 6609 | interview | 630 | 567.3 | 1.1 | 201.2 | 175 | 8.2 | 0 | 0 | 1.09765625 |
| S1 | 7209 | interview | 720 | 794.2 | 0.9 | 1151.8 | 193 | 9.7 | 0 | 0 | 1.30908203125 |
| S1 | 8400 | interview | 1140 | 1449.0 | 0.8 | 1231.8 | 219 | 9.4 | 0 | 0 | 1.5205078125 |

### Seed progress (every report)
| session | records | secs | RSS MB | cpu s | database MB | queue | loadavg | free GB |
|---|---|---|---|---|---|---|---|---|
| S1 | 500 | 37.7 | 46.6 | 51.6 | 17 | leased=19,queued=929 | 6.3486328125 | 21.1 |
| S1 | 1000 | 185.1 | 163.3 | 175.2 | 30 | leased=20,queued=992 | 5.47314453125 | 21.0 |
| S1 | 3499 | 1158.1 | 335.2 | 1223.5 | 67 | leased=14,queued=4889 | 8.7158203125 | 21.1 |
| S1 | 5999 | 2995.9 | 565.3 | 3848.0 | 98 | leased=18,queued=9775 | 6.9609375 | 13.9 |
| S1 | 6129 | 105.7 | 194.4 | 67.2 | 163 | leased=1 | 1.2353515625 | 20.8 |
| S1 | 6249 | 214.6 | 196.3 | 134.2 | 166 | leased=1 | 1.380859375 | 20.8 |
| S1 | 6369 | 322.1 | 197.5 | 201.2 | 168 | leased=1 | 1.24755859375 | 20.8 |
| S1 | 6489 | 432.5 | 200.4 | 269.7 | 171 | leased=1 | 1.1953125 | 20.8 |
| S1 | 6609 | 540.1 | 200.5 | 335.4 | 175 | leased=1 | 1.15234375 | 20.8 |
| S1 | 6759 | 148.8 | 217.9 | 144.6 | 179 | leased=1,queued=6 | 1.63623046875 | 20.7 |
| S1 | 6879 | 292.1 | 220.6 | 268.9 | 182 | leased=1,queued=4 | 2.27294921875 | 20.7 |
| S1 | 6999 | 383.6 | 223.7 | 320.5 | 185 | leased=1,queued=8 | 1.49853515625 | 20.7 |
| S1 | 7119 | 532.3 | 226.3 | 455.7 | 188 | leased=1,queued=4 | 1.65576171875 | 20.7 |
| S1 | 7239 | 684.1 | 545.2 | 577.2 | 191 | leased=1,queued=3 | 2.22998046875 | 20.7 |
| S1 | 7359 | 794.1 | 1151.8 | 632.7 | 193 | None | 1.2705078125 | 20.7 |
| S1 | 7479 | 146.4 | 225.0 | 107.8 | 196 | leased=1,queued=9 | 1.306640625 | 20.7 |
| S1 | 7599 | 295.4 | 739.6 | 214.1 | 198 | leased=1,queued=2 | 1.365234375 | 20.7 |
| S1 | 7719 | 437.6 | 863.0 | 311.9 | 202 | leased=1,queued=7 | 1.37744140625 | 20.7 |
| S1 | 7839 | 556.1 | 1146.8 | 404.6 | 203 | leased=1,queued=7 | 1.33544921875 | 20.7 |
| S1 | 7959 | 742.3 | 1136.3 | 528.2 | 207 | leased=1,queued=2 | 1.265625 | 20.7 |
| S1 | 8079 | 903.6 | 1304.1 | 647.4 | 209 | leased=1,queued=6 | 1.41650390625 | 20.7 |
| S1 | 8199 | 1041.3 | 1094.9 | 748.5 | 212 | leased=1,queued=7 | 1.36962890625 | 20.7 |
| S1 | 8319 | 1195.3 | 1094.9 | 861.4 | 215 | leased=1,queued=3 | 1.3505859375 | 20.7 |
| S1 | 8439 | 1368.8 | 1178.2 | 977.3 | 217 | leased=1,queued=3 | 1.41259765625 | 20.7 |

### Read and mixed levels
| session | records | workload | clients | ok/s | p50 s | p95 s | p99 s | errors | srv CPU % | threads >10% | RSS MB | load |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| S1 | 999 | search | 8 | 262.56 | 0.0278 | 0.0471 | 0.1154 | - | 73.3 | 4/5 | 205.3 | 5.8 |
| S1 | 999 | search | 64 | 351.65 | 0.1747 | 0.2848 | 0.3534 | - | 84.1 | 4/5 | 205.3 | 7.1 |
| S1 | 999 | search | 256 | 359.88 | 0.6939 | 1.0467 | 1.1871 | - | 83.2 | 4/5 | 205.6 | 9.6 |
| S1 | 999 | open | 8 | 271.4 | 0.0263 | 0.045 | 0.11 | {"open:4xx:404":110} | 78.4 | 4/8 | 203.3 | 10.1 |
| S1 | 999 | open | 64 | 417.31 | 0.1473 | 0.2272 | 0.2787 | {"open:4xx:404":179} | 92.8 | 4/10 | 203.3 | 10.4 |
| S1 | 999 | open | 256 | 445.01 | 0.5704 | 0.7887 | 0.9371 | {"open:4xx:404":209} | 97.9 | 4/10 | 203.3 | 10.3 |
| S1 | 999 | list_files | 8 | 443.66 | 0.0164 | 0.0257 | 0.0775 | - | 63.3 | 4/5 | 203.6 | 10.9 |
| S1 | 999 | list_files | 64 | 649.9 | 0.0959 | 0.1547 | 0.2066 | - | 68.9 | 4/5 | 203.6 | 11.2 |
| S1 | 999 | list_files | 256 | 644.73 | 0.3894 | 0.5631 | 0.6085 | - | 77.8 | 4/5 | 203.6 | 11.2 |
| S1 | 999 | ask | 8 | 11.5 | 0.68 | 1.0399 | 1.1173 | - | 96.5 | 4/8 | 187.3 | 11.2 |
| S1 | 999 | ask | 64 | 12.98 | 5.0726 | 7.2564 | 7.9128 | - | 106.9 | 4/8 | 187.3 | 11.2 |
| S1 | 999 | ask | 256 | 8.95 | 18.6927 | 23.7115 | 24.7645 | - | 107.8 | 4/8 | 182.4 | 10.4 |
| S1 | 999 | mix | 256 | 10.2 (all ops) | - | - | - | {"open:4xx:404":3} | 105.8 | 4/8 | 182.7 | 9.9 |
| S1 | 6009 | search | 8 | 117.5 | 0.0711 | 0.1016 | 0.1361 | - | 133.8 | 4/5 | 1070.1 | 3.1 |
| S1 | 6009 | search | 64 | 147.05 | 0.4336 | 0.6421 | 0.6707 | - | 150.1 | 4/5 | 1070.1 | 4.7 |
| S1 | 6009 | search | 256 | 134.92 | 2.0358 | 2.7569 | 2.8585 | - | 149.0 | 4/5 | 1070.1 | 5.9 |
| S1 | 6009 | open | 8 | 310.59 | 0.0216 | 0.0595 | 0.0883 | {"open:4xx:404":369} | 134.8 | 4/9 | 1070.1 | 6.2 |
| S1 | 6009 | open | 64 | 444.76 | 0.124 | 0.2351 | 0.5212 | {"open:4xx:404":536} | 159.8 | 4/11 | 1070.1 | 6.8 |
| S1 | 6009 | open | 256 | 438.96 | 0.4946 | 1.4201 | 2.0793 | {"open:4xx:404":512} | 164.2 | 4/12 | 1070.1 | 7.7 |
| S1 | 6009 | list_files | 8 | 537.01 | 0.014 | 0.0193 | 0.048 | - | 98.6 | 4/5 | 1070.4 | 7.4 |
| S1 | 6009 | list_files | 64 | 812.56 | 0.0764 | 0.1101 | 0.147 | - | 121.5 | 4/5 | 1070.4 | 7.6 |
| S1 | 6009 | list_files | 256 | 833.46 | 0.3111 | 0.4042 | 0.4518 | - | 127.9 | 4/5 | 1070.4 | 7.7 |
| S1 | 6009 | ask | 8 | 3.9 | 2.0391 | 2.5902 | 2.7732 | - | 121.3 | 4/6 | 1070.8 | 9.5 |
| S1 | 6009 | ask | 64 | 3.39 | 14.808 | 16.9916 | 17.6405 | - | 121.6 | 4/7 | 1070.8 | 8.6 |
| S1 | 6009 | ask | 256 | 0.0 (all ops) | - | - | - | - | 120.5 | 4/7 | 1070.8 | 7.9 |
| S1 | 6009 | mix | 256 | 6.1 (all ops) | - | - | - | {"open:4xx:404":3} | 199.6 | 4/8 | 1070.8 | 9.1 |
| S1 | 8499 | search | 8 | 113.85 | 0.0708 | 0.1086 | 0.1446 | - | 134.6 | 4/5 | 1231.8 | 1.5 |
| S1 | 8499 | search | 64 | 146.52 | 0.4749 | 0.6244 | 0.6762 | - | 153.0 | 4/5 | 1231.8 | 3.3 |
| S1 | 8499 | search | 256 | 156.38 | 1.8374 | 2.3137 | 2.4288 | - | 147.9 | 4/5 | 1231.8 | 5.7 |
| S1 | 8499 | open | 8 | 291.51 | 0.0221 | 0.0752 | 0.1098 | {"open:4xx:404":358} | 129.2 | 4/8 | 1169.5 | 5.6 |
| S1 | 8499 | open | 64 | 439.57 | 0.1185 | 0.3348 | 0.6561 | {"open:4xx:404":530} | 157.7 | 4/9 | 1169.5 | 6.6 |
| S1 | 8499 | open | 256 | 425.09 | 0.4838 | 1.7938 | 2.7943 | {"open:4xx:404":475} | 158.4 | 4/13 | 1169.6 | 7.8 |
| S1 | 8499 | list_files | 8 | 477.56 | 0.0155 | 0.0223 | 0.0544 | - | 92.1 | 4/5 | 1169.9 | 7.3 |
| S1 | 8499 | list_files | 64 | 788.83 | 0.08 | 0.11 | 0.1417 | - | 120.6 | 4/5 | 1169.9 | 8.0 |
| S1 | 8499 | list_files | 256 | 756.12 | 0.3441 | 0.4588 | 0.5284 | - | 127.7 | 4/5 | 1169.9 | 9.1 |
| S1 | 8499 | ask | 8 | 3.85 | 2.023 | 2.4508 | 2.5318 | - | 96.2 | 4/6 | 1170.4 | 9.5 |
| S1 | 8499 | ask | 64 | 3.2 | 15.298 | 18.0179 | 19.1616 | - | 94.0 | 4/8 | 1170.4 | 8.3 |
| S1 | 8499 | ask | 256 | 0.0 (all ops) | - | - | - | - | 87.1 | 4/8 | 1170.4 | 8.8 |
| S1 | 8499 | mix | 256 | 3.6 (all ops) | - | - | - | {"open:4xx:404":3} | 163.1 | 4/7 | 1170.7 | 9.2 |
| S1 | 8499 | search | 64 | 166.81 | 0.3985 | 0.5777 | 0.7323 | - | 152.0 | 4/5 | 190.8 | 0.9 |
| S1 | 8499 | open | 64 | 486.12 | 0.1064 | 0.3491 | 0.5693 | {"open:4xx:404":741} | 150.0 | 4/11 | 191.0 | 4.7 |
| S1 | 8499 | ask | 8 | 4.04 | 1.9262 | 2.4389 | 2.6055 | - | 84.6 | 4/11 | 194.5 | 6.0 |
| S1 | 8617 | search | 8 | 141.89 | 0.0591 | 0.0845 | 0.1038 | - | 115.4 | 4/5 | 152.5 | 1.9 |

Mixed S1 (999 records, 256 clients, 60.0 s):
| operation | ok/s | p50 s | p95 s | p99 s | errors |
|---|---|---|---|---|---|
| ask | 0.42 | 53.0956 | 60.9763 | 62.7375 | - |
| list_files | 1.27 | 3.6707 | 5.0494 | 5.4501 | - |
| open | 2.37 | 5.506 | 6.9357 | 8.4552 | {"4xx:404": 3} |
| search | 5.42 | 5.7974 | 8.8481 | 10.1488 | - |
| thread_create | 0.73 | 22.2328 | 55.7043 | 61.5649 | - |
| write_file | 0.05 | 10.3304 | 11.4657 | 11.4657 | - |
missing 0, leaks 0, queued after load queued=4, queue_wait {'idle': True, 'queued0_s': 13.0, 'leased_at_queued0': 0, 'idle_s': 13.0}, ack_to_readable {'sampled': 0, 'readable': 0, 'never_readable': 0, 'p50_s': None, 'p95_s': None, 'max_s': None, 'over_60s': 0}, work {'file:accepted': 3}

Mixed S1 (6009 records, 256 clients, 60.0 s):
| operation | ok/s | p50 s | p95 s | p99 s | errors |
|---|---|---|---|---|---|
| list_files | 0.73 | 6.8089 | 7.4343 | 7.7803 | - |
| open | 1.93 | 7.7962 | 10.7462 | 40.0105 | {"4xx:404": 3} |
| search | 2.98 | 26.3114 | 47.7889 | 49.4514 | - |
| thread_create | 0.48 | 23.2113 | 60.9172 | 62.3773 | - |
missing None, leaks None, queued after load leased=1, queue_wait None, ack_to_readable None, work {}

Mixed S1 (8499 records, 256 clients, 60.0 s):
| operation | ok/s | p50 s | p95 s | p99 s | errors |
|---|---|---|---|---|---|
| list_files | 0.75 | 8.0007 | 11.7099 | 12.3004 | - |
| open | 1.42 | 9.7972 | 16.4211 | 17.0959 | {"4xx:404": 3} |
| search | 1.15 | 33.7778 | 42.6238 | 44.7115 | - |
| thread_create | 0.3 | 25.0343 | 59.3671 | 59.3671 | - |
missing None, leaks None, queued after load None, queue_wait None, ack_to_readable None, work {}

### Restarts
- S1: {"stop_s": 0.7, "graceful": true, "rss_before_mb": 1170.7, "seed": 8499, "healthz_s": 3.36, "first_search_s": 0.03, "first_search_status": 200, "first_ask_s": 0.9, "first_ask_status": 200, "second_search_s": 0.03, "second_search_status": 200, "since_start_to_first_answer_s": 4.31, "rss_after_mb": 134.0, "loadavg": 7.67578125}
- S1: {"stop_s": 25.1, "graceful": true, "rss_before_mb": 235.7, "seed": 8499, "healthz_s": 3.5, "first_search_s": 0.03, "first_search_status": 200, "first_ask_s": 1.42, "first_ask_status": 200, "second_search_s": 0.04, "second_search_status": 200, "since_start_to_first_answer_s": 4.99, "rss_after_mb": 180.4, "loadavg": 4.30419921875}

### Guards and other events
- PW1: {"event": "snapshot", "seed": 0, "rss_mb": 53.7, "loadavg": 6.07861328125, "free_gb": 20.4, "cpu_s": 8.5, "jobs": null, "db_mb": 13, "relations_mb": {"node_text(partitions)": 2.8, "commits": 0.8, "node_versions": 0.5, "edge_versions": 0.4, "usage_events": 0.3, "sessions": 0.1, "jobs": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 839, "node_versions": 1271, "edge_versions": 420, "node_text": 1271, "jobs": 0}, "rss2_mb": null, "t": "00:32:56"}
- PW1: {"event": "end", "rss_mb": 53.7, "data_mb": 1, "t": "00:32:56"}
- PW8: {"event": "snapshot", "seed": 0, "rss_mb": 87.7, "loadavg": 6.14453125, "free_gb": 20.3, "cpu_s": 33.3, "jobs": null, "db_mb": 17, "relations_mb": {"node_text(partitions)": 4.3, "commits": 1.4, "node_versions": 1.3, "usage_events": 1.0, "edge_versions": 0.8, "jobs": 0.3, "sessions": 0.1, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 1561, "node_versions": 3684, "edge_versions": 1585, "node_text": 3684, "jobs": 0}, "rss2_mb": null, "t": "00:33:59"}
- PW8: {"event": "end", "rss_mb": 87.7, "data_mb": 3, "t": "00:33:59"}
- PW64: {"event": "snapshot", "seed": 0, "rss_mb": 56.3, "loadavg": 5.66748046875, "free_gb": 19.8, "cpu_s": 33.9, "jobs": null, "db_mb": 13, "relations_mb": {"node_text(partitions)": 2.2, "node_versions": 0.8, "commits": 0.7, "edge_versions": 0.5, "usage_events": 0.4, "jobs": 0.2, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 712, "node_versions": 1801, "edge_versions": 728, "node_text": 1801, "jobs": 0}, "rss2_mb": null, "t": "00:34:41"}
- PW64: {"event": "end", "rss_mb": 56.4, "data_mb": 16, "t": "00:34:41"}
- PW256: {"event": "snapshot", "seed": 0, "rss_mb": 54.1, "loadavg": 6.86669921875, "free_gb": 19.8, "cpu_s": 26.7, "jobs": "leased=1,queued=1", "db_mb": 10, "relations_mb": {"node_text(partitions)": 0.5, "node_versions": 0.4, "commits": 0.3, "usage_events": 0.2, "sessions": 0.1, "edge_versions": 0.1, "jobs": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 232, "node_versions": 536, "edge_versions": 71, "node_text": 536, "jobs": 3}, "rss2_mb": null, "t": "00:35:08"}
- PW256: {"event": "end", "rss_mb": 54.2, "data_mb": 1, "t": "00:35:08"}
- PW64L: {"event": "snapshot", "seed": 0, "rss_mb": 112.6, "loadavg": 6.0625, "free_gb": 19.7, "cpu_s": 178.9, "jobs": null, "db_mb": 20, "relations_mb": {"node_text(partitions)": 5.9, "commits": 1.8, "node_versions": 1.7, "edge_versions": 1.1, "usage_events": 0.9, "sessions": 0.2, "jobs": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 1970, "node_versions": 4826, "edge_versions": 2204, "node_text": 4826, "jobs": 0}, "rss2_mb": null, "t": "00:38:22"}
- PW64L: {"event": "end", "rss_mb": 112.6, "data_mb": 19, "t": "00:38:22"}
- PW256L: {"event": "snapshot", "seed": 0, "rss_mb": 65.3, "loadavg": 8.9130859375, "free_gb": 18.6, "cpu_s": 161.3, "jobs": null, "db_mb": 12, "relations_mb": {"node_text(partitions)": 1.7, "node_versions": 0.8, "commits": 0.7, "usage_events": 0.5, "edge_versions": 0.4, "jobs": 0.2, "sessions": 0.2, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 635, "node_versions": 1600, "edge_versions": 377, "node_text": 1600, "jobs": 0}, "rss2_mb": null, "t": "00:40:33"}
- PW256L: {"event": "end", "rss_mb": 65.3, "data_mb": 89, "t": "00:40:33"}
- PW1: {"event": "snapshot", "seed": 0, "rss_mb": 56.2, "loadavg": 4.00830078125, "free_gb": 18.7, "cpu_s": 11.1, "jobs": null, "db_mb": 13, "relations_mb": {"node_text(partitions)": 3.0, "commits": 0.9, "node_versions": 0.7, "edge_versions": 0.3, "usage_events": 0.3, "jobs": 0.2, "sessions": 0.1, "tenants": 0.0, "tenant_domains": 0.0, "branches": 0.0}, "rows": {"commits": 982, "node_versions": 1499, "edge_versions": 520, "node_text": 1499, "jobs": 0}, "rss2_mb": null, "t": "00:41:41"}
- PW1: {"event": "end", "rss_mb": 56.2, "data_mb": 1, "t": "00:41:41"}
- PW8: {"event": "snapshot", "seed": 0, "rss_mb": 101.5, "loadavg": 4.44287109375, "free_gb": 18.7, "cpu_s": 48.3, "jobs": null, "db_mb": 20, "relations_mb": {"node_text(partitions)": 6.2, "commits": 1.7, "node_versions": 1.6, "usage_events": 1.2, "edge_versions": 0.9, "sessions": 0.1, "jobs": 0.1, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 1888, "node_versions": 4492, "edge_versions": 1966, "node_text": 4492, "jobs": 0}, "rss2_mb": null, "t": "00:42:49"}
- PW8: {"event": "end", "rss_mb": 101.5, "data_mb": 4, "t": "00:42:49"}
- PW64: {"event": "snapshot", "seed": 0, "rss_mb": 66.9, "loadavg": 7.31689453125, "free_gb": 18.8, "cpu_s": 39.8, "jobs": null, "db_mb": 13, "relations_mb": {"node_text(partitions)": 2.5, "commits": 0.8, "node_versions": 0.8, "edge_versions": 0.5, "usage_events": 0.4, "jobs": 0.2, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 801, "node_versions": 2045, "edge_versions": 840, "node_text": 2045, "jobs": 0}, "rss2_mb": null, "t": "00:43:27"}
- PW64: {"event": "end", "rss_mb": 66.9, "data_mb": 18, "t": "00:43:27"}
- PW256: {"event": "snapshot", "seed": 0, "rss_mb": 53.9, "loadavg": 6.96435546875, "free_gb": 18.8, "cpu_s": 27.3, "jobs": "queued=1", "db_mb": 10, "relations_mb": {"node_text(partitions)": 0.5, "commits": 0.3, "node_versions": 0.3, "usage_events": 0.2, "sessions": 0.2, "edge_versions": 0.1, "jobs": 0.1, "tenants": 0.0, "tenant_domains": 0.0, "branches": 0.0}, "rows": {"commits": 229, "node_versions": 530, "edge_versions": 71, "node_text": 530, "jobs": 2}, "rss2_mb": null, "t": "00:43:54"}
- PW256: {"event": "end", "rss_mb": 54.2, "data_mb": 1, "t": "00:43:54"}
- PW64L: {"event": "snapshot", "seed": 0, "rss_mb": 116.1, "loadavg": 7.5400390625, "free_gb": 12.4, "cpu_s": 188.2, "jobs": null, "db_mb": 20, "relations_mb": {"node_text(partitions)": 5.5, "node_versions": 1.8, "commits": 1.7, "edge_versions": 1.2, "usage_events": 0.9, "jobs": 0.4, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 2059, "node_versions": 5035, "edge_versions": 2306, "node_text": 5035, "jobs": 0}, "rss2_mb": null, "t": "00:47:10"}
- PW64L: {"event": "end", "rss_mb": 116.1, "data_mb": 19, "t": "00:47:10"}
- PW256L: {"event": "snapshot", "seed": 0, "rss_mb": 66.4, "loadavg": 8.08203125, "free_gb": 12.3, "cpu_s": 155.1, "jobs": null, "db_mb": 12, "relations_mb": {"node_text(partitions)": 1.5, "commits": 0.7, "node_versions": 0.6, "usage_events": 0.5, "edge_versions": 0.4, "jobs": 0.2, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 612, "node_versions": 1528, "edge_versions": 342, "node_text": 1528, "jobs": 0}, "rss2_mb": null, "t": "00:49:20"}
- PW256L: {"event": "end", "rss_mb": 66.4, "data_mb": 86, "t": "00:49:20"}
- PX8: {"event": "snapshot", "seed": 0, "rss_mb": 98.0, "loadavg": 4.2451171875, "free_gb": 12.4, "cpu_s": 50.2, "jobs": null, "db_mb": 19, "relations_mb": {"node_text(partitions)": 5.1, "commits": 1.6, "node_versions": 1.5, "usage_events": 1.2, "edge_versions": 0.9, "jobs": 0.3, "sessions": 0.1, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 1857, "node_versions": 4393, "edge_versions": 1921, "node_text": 4393, "jobs": 0}, "rss2_mb": null, "t": "00:50:59"}
- PX8: {"event": "end", "rss_mb": 98.0, "data_mb": 4, "t": "00:50:59"}
- PX64: {"event": "snapshot", "seed": 0, "rss_mb": 66.0, "loadavg": 5.8603515625, "free_gb": 12.4, "cpu_s": 33.5, "jobs": null, "db_mb": 13, "relations_mb": {"node_text(partitions)": 2.1, "node_versions": 0.7, "commits": 0.7, "edge_versions": 0.5, "usage_events": 0.4, "jobs": 0.2, "sessions": 0.1, "tenants": 0.0, "tenant_domains": 0.0, "branches": 0.0}, "rows": {"commits": 709, "node_versions": 1798, "edge_versions": 728, "node_text": 1798, "jobs": 0}, "rss2_mb": null, "t": "00:51:37"}
- PX64: {"event": "end", "rss_mb": 66.0, "data_mb": 18, "t": "00:51:37"}
- PX256: {"event": "snapshot", "seed": 0, "rss_mb": 53.6, "loadavg": 5.87841796875, "free_gb": 12.4, "cpu_s": 27.3, "jobs": "leased=1,queued=2", "db_mb": 10, "relations_mb": {"node_text(partitions)": 0.5, "node_versions": 0.4, "commits": 0.3, "usage_events": 0.2, "sessions": 0.1, "edge_versions": 0.1, "jobs": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 218, "node_versions": 512, "edge_versions": 76, "node_text": 515, "jobs": 4}, "rss2_mb": null, "t": "00:52:05"}
- PX256: {"event": "end", "rss_mb": 53.7, "data_mb": 1, "t": "00:52:05"}
- PX8p: {"event": "snapshot", "seed": 0, "rss_mb": 87.8, "loadavg": 5.642578125, "free_gb": 12.6, "cpu_s": 36.8, "jobs": null, "db_mb": 18, "relations_mb": {"node_text(partitions)": 5.0, "commits": 1.5, "node_versions": 1.4, "usage_events": 1.1, "edge_versions": 0.8, "jobs": 0.4, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 1684, "node_versions": 3959, "edge_versions": 1712, "node_text": 3959, "jobs": 0}, "rss2_mb": null, "t": "00:53:07"}
- PX8p: {"event": "end", "rss_mb": 87.8, "data_mb": 3, "t": "00:53:07"}
- PW1: {"event": "snapshot", "seed": 0, "rss_mb": 57.6, "loadavg": 0.93017578125, "free_gb": 20.9, "cpu_s": 11.6, "jobs": null, "db_mb": 14, "relations_mb": {"node_text(partitions)": 3.0, "commits": 1.0, "node_versions": 0.6, "edge_versions": 0.4, "usage_events": 0.4, "jobs": 0.1, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 1051, "node_versions": 1632, "edge_versions": 596, "node_text": 1632, "jobs": 0}, "rss2_mb": null, "t": "04:46:33"}
- PW1: {"event": "end", "rss_mb": 57.6, "data_mb": 1, "t": "04:46:33"}
- PW8: {"event": "snapshot", "seed": 0, "rss_mb": 43.5, "loadavg": 2.0625, "free_gb": 20.9, "cpu_s": 49.9, "jobs": null, "db_mb": 20, "relations_mb": {"node_text(partitions)": 5.8, "commits": 1.7, "node_versions": 1.6, "usage_events": 1.3, "edge_versions": 0.9, "jobs": 0.3, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 1982, "node_versions": 4662, "edge_versions": 2017, "node_text": 4662, "jobs": 0}, "rss2_mb": null, "t": "04:47:29"}
- PW8: {"event": "end", "rss_mb": 43.5, "data_mb": 4, "t": "04:47:29"}
- PW64: {"event": "snapshot", "seed": 0, "rss_mb": 65.6, "loadavg": 3.95654296875, "free_gb": 20.9, "cpu_s": 48.6, "jobs": null, "db_mb": 14, "relations_mb": {"node_text(partitions)": 2.5, "commits": 0.9, "node_versions": 0.8, "edge_versions": 0.6, "usage_events": 0.4, "jobs": 0.2, "sessions": 0.2, "tenants": 0.0, "tenant_domains": 0.0, "branches": 0.0}, "rows": {"commits": 858, "node_versions": 2168, "edge_versions": 896, "node_text": 2168, "jobs": 0}, "rss2_mb": null, "t": "04:48:10"}
- PW64: {"event": "end", "rss_mb": 65.6, "data_mb": 16, "t": "04:48:10"}
- PW256: {"event": "snapshot", "seed": 0, "rss_mb": 53.9, "loadavg": 4.42578125, "free_gb": 20.9, "cpu_s": 34.8, "jobs": "queued=1", "db_mb": 10, "relations_mb": {"node_text(partitions)": 0.6, "commits": 0.4, "node_versions": 0.4, "usage_events": 0.3, "sessions": 0.1, "edge_versions": 0.1, "jobs": 0.1, "tenants": 0.0, "tenant_domains": 0.0, "branches": 0.0}, "rows": {"commits": 266, "node_versions": 605, "edge_versions": 70, "node_text": 605, "jobs": 2}, "rss2_mb": null, "t": "04:48:36"}
- PW256: {"event": "end", "rss_mb": 54.1, "data_mb": 1, "t": "04:48:36"}
- PW64L: {"event": "snapshot", "seed": 0, "rss_mb": 128.7, "loadavg": 2.8134765625, "free_gb": 20.9, "cpu_s": 262.4, "jobs": null, "db_mb": 23, "relations_mb": {"node_text(partitions)": 7.5, "node_versions": 2.1, "commits": 2.1, "edge_versions": 1.4, "usage_events": 1.1, "jobs": 0.2, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 2481, "node_versions": 6108, "edge_versions": 2830, "node_text": 6108, "jobs": 0}, "rss2_mb": null, "t": "04:51:59"}
- PW64L: {"event": "end", "rss_mb": 128.6, "data_mb": 18, "t": "04:51:59"}
- PW256L: {"event": "snapshot", "seed": 0, "rss_mb": 64.0, "loadavg": 7.18408203125, "free_gb": 20.8, "cpu_s": 207.8, "jobs": null, "db_mb": 13, "relations_mb": {"node_text(partitions)": 1.8, "node_versions": 0.7, "commits": 0.7, "usage_events": 0.5, "edge_versions": 0.4, "jobs": 0.1, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 655, "node_versions": 1664, "edge_versions": 408, "node_text": 1664, "jobs": 0}, "rss2_mb": null, "t": "04:54:10"}
- PW256L: {"event": "end", "rss_mb": 64.0, "data_mb": 103, "t": "04:54:10"}
- PL8: {"event": "end", "rss_mb": 50.6, "data_mb": 1, "t": "05:03:59"}
- PL64: {"event": "end", "rss_mb": 80.4, "data_mb": 2, "t": "05:11:48"}
- PI4: {"event": "end", "rss_mb": 54.3, "data_mb": 1, "t": "00:53:50"}
- PI8: {"event": "end", "rss_mb": 53.8, "data_mb": 1, "t": "00:54:19"}
- PI16: {"event": "end", "rss_mb": 48.2, "data_mb": 1, "t": "00:54:51"}
- PU8: {"event": "end", "rss_mb": 60.8, "data_mb": 13, "t": "00:55:44"}
- PI4: {"event": "end", "rss_mb": 50.5, "data_mb": 1, "t": "04:58:30"}
- PI8: {"event": "end", "rss_mb": 51.6, "data_mb": 1, "t": "04:58:57"}
- PI16: {"event": "end", "rss_mb": 53.2, "data_mb": 2, "t": "04:59:26"}
- PU8: {"event": "end", "rss_mb": 65.5, "data_mb": 15, "t": "05:00:19"}
- PT64: {"event": "snapshot", "seed": 0, "rss_mb": 32.5, "loadavg": 6.41943359375, "free_gb": 12.5, "cpu_s": 0.6, "jobs": null, "db_mb": 9, "relations_mb": {"node_text(partitions)": 0.2, "node_versions": 0.2, "commits": 0.2, "sessions": 0.1, "edge_versions": 0.1, "jobs": 0.1, "tenants": 0.0, "tenant_domains": 0.0, "usage_events": 0.0, "branches": 0.0}, "rss2_mb": null, "t": "00:55:48"}
- PT64: {"event": "snapshot", "seed": 0, "rss_mb": 67.5, "loadavg": 10.28076171875, "free_gb": 12.5, "cpu_s": 20.8, "jobs": null, "db_mb": 13, "relations_mb": {"node_text(partitions)": 2.5, "node_versions": 0.8, "commits": 0.8, "usage_events": 0.5, "edge_versions": 0.5, "jobs": 0.2, "sessions": 0.1, "tenants": 0.0, "tenant_domains": 0.0, "branches": 0.0}, "rows": {"commits": 778, "node_versions": 2039, "edge_versions": 858, "node_text": 2039, "jobs": 0}, "rss2_mb": 71.3, "t": "00:56:27"}
- PT64: {"event": "end", "rss_mb": 67.5, "data_mb": 18, "t": "00:56:28"}
- PT64L: {"event": "snapshot", "seed": 0, "rss_mb": 32.5, "loadavg": 9.857421875, "free_gb": 12.6, "cpu_s": 0.7, "jobs": null, "db_mb": 9, "relations_mb": {"node_versions": 0.2, "node_text(partitions)": 0.2, "commits": 0.2, "sessions": 0.1, "edge_versions": 0.1, "jobs": 0.1, "tenants": 0.0, "tenant_domains": 0.0, "usage_events": 0.0, "branches": 0.0}, "rss2_mb": null, "t": "00:56:32"}
- PT64L: {"event": "snapshot", "seed": 0, "rss_mb": 134.9, "loadavg": 8.05908203125, "free_gb": 12.5, "cpu_s": 119.1, "jobs": null, "db_mb": 22, "relations_mb": {"node_text(partitions)": 6.2, "node_versions": 2.0, "commits": 1.9, "edge_versions": 1.4, "usage_events": 1.4, "jobs": 0.4, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 2102, "node_versions": 5739, "edge_versions": 2839, "node_text": 5739, "jobs": 0}, "rss2_mb": 138.4, "t": "00:59:30"}
- PT64L: {"event": "end", "rss_mb": 134.9, "data_mb": 25, "t": "00:59:30"}
- PT64: {"event": "snapshot", "seed": 0, "rss_mb": 31.7, "loadavg": 6.6884765625, "free_gb": 20.9, "cpu_s": 0.6, "jobs": null, "db_mb": 9, "relations_mb": {"node_text(partitions)": 0.2, "node_versions": 0.2, "commits": 0.2, "sessions": 0.1, "edge_versions": 0.1, "jobs": 0.1, "tenants": 0.0, "tenant_domains": 0.0, "usage_events": 0.0, "branches": 0.0}, "rss2_mb": null, "t": "04:54:16"}
- PT64: {"event": "snapshot", "seed": 0, "rss_mb": 81.7, "loadavg": 7.11328125, "free_gb": 20.9, "cpu_s": 29.9, "jobs": null, "db_mb": 15, "relations_mb": {"node_text(partitions)": 3.2, "node_versions": 1.1, "commits": 1.1, "edge_versions": 0.8, "usage_events": 0.7, "jobs": 0.3, "sessions": 0.1, "tenants": 0.0, "tenant_domains": 0.0, "branches": 0.0}, "rows": {"commits": 903, "node_versions": 2569, "edge_versions": 1188, "node_text": 2569, "jobs": 0}, "rss2_mb": 65.1, "t": "04:54:57"}
- PT64: {"event": "end", "rss_mb": 80.8, "data_mb": 21, "t": "04:54:57"}
- PT64L: {"event": "snapshot", "seed": 0, "rss_mb": 31.0, "loadavg": 6.62353515625, "free_gb": 20.9, "cpu_s": 0.6, "jobs": null, "db_mb": 9, "relations_mb": {"node_versions": 0.2, "node_text(partitions)": 0.2, "commits": 0.1, "sessions": 0.1, "edge_versions": 0.1, "jobs": 0.1, "tenants": 0.0, "tenant_domains": 0.0, "usage_events": 0.0, "branches": 0.0}, "rss2_mb": null, "t": "04:55:01"}
- PT64L: {"event": "snapshot", "seed": 0, "rss_mb": 147.2, "loadavg": 6.84716796875, "free_gb": 20.9, "cpu_s": 153.3, "jobs": null, "db_mb": 25, "relations_mb": {"node_text(partitions)": 7.7, "node_versions": 2.4, "commits": 2.4, "usage_events": 1.8, "edge_versions": 1.5, "jobs": 0.7, "sessions": 0.1, "branches": 0.1, "lines": 0.1, "tenants": 0.0}, "rows": {"commits": 2767, "node_versions": 7088, "edge_versions": 3453, "node_text": 7088, "jobs": 0}, "rss2_mb": 147.0, "t": "04:58:02"}
- PT64L: {"event": "end", "rss_mb": 147.0, "data_mb": 25, "t": "04:58:02"}
- S1: {"event": "snapshot", "seed": 999, "rss_mb": 203.0, "loadavg": 5.7685546875, "free_gb": 21.0, "cpu_s": 222.9, "jobs": null, "db_mb": 34, "relations_mb": {"node_text(partitions)": 12.6, "commits": 4.0, "node_versions": 3.8, "usage_events": 3.2, "edge_versions": 1.9, "jobs": 0.2, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 4957, "node_versions": 11450, "edge_versions": 5125, "node_text": 11450, "jobs": 0}, "rss2_mb": null, "t": "01:04:59"}
- S1: {"event": "snapshot", "seed": 999, "rss_mb": 182.4, "loadavg": 9.9384765625, "free_gb": 21.0, "cpu_s": 487.6, "jobs": null, "db_mb": 35, "relations_mb": {"node_text(partitions)": 12.6, "commits": 4.0, "usage_events": 3.9, "node_versions": 3.8, "edge_versions": 1.9, "jobs": 0.2, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 4957, "node_versions": 11450, "edge_versions": 5125, "node_text": 11450, "jobs": 0}, "rss2_mb": null, "t": "01:10:08"}
- S1: {"event": "snapshot", "seed": 999, "rss_mb": 168.1, "loadavg": 8.1982421875, "free_gb": 21.0, "cpu_s": 576.4, "jobs": null, "db_mb": 36, "relations_mb": {"node_text(partitions)": 12.9, "usage_events": 4.1, "commits": 4.1, "node_versions": 3.9, "edge_versions": 2.0, "jobs": 0.2, "sessions": 0.1, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 5060, "node_versions": 11696, "edge_versions": 5172, "node_text": 11696, "jobs": 0}, "rss2_mb": null, "t": "01:11:32"}
- S1: {"event": "end", "rss_mb": 168.1, "data_mb": 10, "t": "01:11:32"}
- S1: {"event": "end", "rss_mb": 46.1, "data_mb": 10, "t": "01:19:28"}
- S1: {"event": "snapshot", "seed": 6009, "rss_mb": 1070.0, "loadavg": 3.2099609375, "free_gb": 20.8, "cpu_s": 5991.9, "jobs": null, "db_mb": 162, "relations_mb": {"node_text(partitions)": 77.6, "commits": 21.1, "node_versions": 20.9, "usage_events": 19.5, "edge_versions": 11.0, "jobs": 3.0, "sessions": 0.2, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 27979, "node_versions": 65491, "edge_versions": 30224, "node_text": 65491, "jobs": 0}, "rss2_mb": null, "t": "03:20:50"}
- S1: {"event": "snapshot", "seed": 6009, "rss_mb": 1070.8, "loadavg": 8.814453125, "free_gb": 20.8, "cpu_s": 6407.4, "jobs": null, "db_mb": 160, "relations_mb": {"node_text(partitions)": 77.6, "commits": 21.1, "node_versions": 20.9, "usage_events": 19.8, "edge_versions": 11.0, "jobs": 0.7, "sessions": 0.2, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 27979, "node_versions": 65491, "edge_versions": 30224, "node_text": 65491, "jobs": 0}, "rss2_mb": null, "t": "03:26:03"}
- S1: {"event": "snapshot", "seed": 6009, "rss_mb": 1070.8, "loadavg": 6.68408203125, "free_gb": 20.8, "cpu_s": 6536.6, "jobs": "leased=1", "db_mb": 160, "relations_mb": {"node_text(partitions)": 77.7, "commits": 21.1, "node_versions": 21.0, "usage_events": 19.8, "edge_versions": 11.0, "jobs": 0.7, "sessions": 0.2, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 28012, "node_versions": 65558, "edge_versions": 30225, "node_text": 65558, "jobs": 1}, "rss2_mb": null, "t": "03:27:09"}
- S1: {"event": "end", "rss_mb": 1070.8, "data_mb": 61, "t": "03:27:10"}
- S1: {"event": "end", "rss_mb": 89.9, "data_mb": 61, "t": "03:37:38"}
- S1: {"event": "snapshot", "seed": 6639, "rss_mb": 201.2, "loadavg": 1.09765625, "free_gb": 20.8, "cpu_s": 352.6, "jobs": null, "db_mb": 175, "relations_mb": {"node_text(partitions)": 87.4, "commits": 23.3, "node_versions": 22.6, "usage_events": 20.4, "edge_versions": 12.3, "jobs": 0.7, "sessions": 0.2, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rss2_mb": null, "t": "03:47:25"}
- S1: {"event": "end", "rss_mb": 201.2, "data_mb": 67, "t": "03:47:25"}
- S1: {"event": "snapshot", "seed": 7359, "rss_mb": 1151.8, "loadavg": 1.30908203125, "free_gb": 20.7, "cpu_s": 636.9, "jobs": null, "db_mb": 193, "relations_mb": {"node_text(partitions)": 98.2, "commits": 25.8, "node_versions": 24.6, "usage_events": 21.3, "edge_versions": 13.8, "jobs": 0.7, "sessions": 0.2, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rss2_mb": null, "t": "04:01:13"}
- S1: {"event": "end", "rss_mb": 1151.8, "data_mb": 81, "t": "04:01:14"}
- S1: {"event": "snapshot", "seed": 8499, "rss_mb": 1231.8, "loadavg": 1.5205078125, "free_gb": 20.7, "cpu_s": 1024.0, "jobs": null, "db_mb": 219, "relations_mb": {"node_text(partitions)": 114.7, "commits": 29.0, "node_versions": 27.5, "usage_events": 22.7, "edge_versions": 15.5, "jobs": 0.7, "sessions": 0.2, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 37937, "node_versions": 85114, "edge_versions": 42677, "node_text": 85114, "jobs": 0}, "rss2_mb": null, "t": "04:25:55"}
- S1: {"event": "snapshot", "seed": 8499, "rss_mb": 1170.4, "loadavg": 9.15234375, "free_gb": 20.7, "cpu_s": 1411.7, "jobs": null, "db_mb": 219, "relations_mb": {"node_text(partitions)": 114.7, "commits": 29.0, "node_versions": 27.5, "usage_events": 23.0, "edge_versions": 15.5, "jobs": 0.7, "sessions": 0.2, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 37937, "node_versions": 85114, "edge_versions": 42677, "node_text": 85114, "jobs": 0}, "rss2_mb": null, "t": "04:31:08"}
- S1: {"event": "snapshot", "seed": 8499, "rss_mb": 1170.7, "loadavg": 8.25732421875, "free_gb": 20.7, "cpu_s": 1519.1, "jobs": null, "db_mb": 219, "relations_mb": {"node_text(partitions)": 114.7, "commits": 29.0, "node_versions": 27.5, "usage_events": 23.0, "edge_versions": 15.5, "jobs": 0.7, "sessions": 0.3, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 37956, "node_versions": 85152, "edge_versions": 42677, "node_text": 85152, "jobs": 0}, "rss2_mb": null, "t": "04:32:14"}
- S1: {"event": "snapshot", "seed": 8499, "rss_mb": 134.0, "loadavg": 7.67578125, "free_gb": 20.7, "cpu_s": 2.8, "jobs": "queued=1", "db_mb": 219, "relations_mb": {"node_text(partitions)": 114.7, "commits": 29.0, "node_versions": 27.5, "usage_events": 23.0, "edge_versions": 15.5, "jobs": 0.7, "sessions": 0.3, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rss2_mb": null, "t": "04:32:20"}
- S1: {"event": "snapshot", "seed": 8499, "rss_mb": 1359.8, "loadavg": 1.21875, "free_gb": 20.7, "cpu_s": 99.6, "jobs": null, "db_mb": 220, "relations_mb": {"node_text(partitions)": 115.3, "commits": 29.2, "node_versions": 27.5, "usage_events": 23.2, "edge_versions": 15.5, "jobs": 0.7, "sessions": 0.3, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 38150, "node_versions": 85534, "edge_versions": 42851, "node_text": 85534, "jobs": 0}, "rss2_mb": null, "t": "04:36:36"}
- S1: {"event": "end", "rss_mb": 1359.8, "data_mb": 100, "t": "04:36:36"}
- S1: {"event": "snapshot", "seed": 8499, "rss_mb": 1151.9, "loadavg": 3.2333984375, "free_gb": 20.7, "cpu_s": 261.1, "jobs": "leased=1", "db_mb": 221, "relations_mb": {"node_text(partitions)": 115.9, "commits": 29.4, "node_versions": 27.6, "usage_events": 23.4, "edge_versions": 15.7, "jobs": 0.8, "sessions": 0.3, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 38347, "node_versions": 86003, "edge_versions": 43067, "node_text": 86003, "jobs": 0}, "rss2_mb": null, "t": "04:40:40"}
- S1: {"event": "end", "rss_mb": 1151.9, "data_mb": 100, "t": "04:40:41"}
- S1: {"event": "snapshot", "seed": 8574, "rss_mb": 1182.4, "loadavg": 2.6064453125, "free_gb": 20.7, "cpu_s": 152.0, "jobs": null, "db_mb": 223, "relations_mb": {"node_text(partitions)": 116.6, "commits": 29.6, "node_versions": 27.7, "usage_events": 23.5, "edge_versions": 15.8, "jobs": 0.8, "sessions": 0.3, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rows": {"commits": 38556, "node_versions": 86482, "edge_versions": 43290, "node_text": 86482, "jobs": 0}, "rss2_mb": null, "t": "04:43:48"}
- S1: {"event": "end", "rss_mb": 1182.4, "data_mb": 101, "t": "04:43:48"}
- S1: {"event": "snapshot", "seed": 8617, "rss_mb": 152.5, "loadavg": 2.6494140625, "free_gb": 20.7, "cpu_s": 18.0, "jobs": null, "db_mb": 222, "relations_mb": {"node_text(partitions)": 116.6, "commits": 29.6, "node_versions": 27.7, "usage_events": 23.5, "edge_versions": 15.8, "jobs": 0.7, "sessions": 0.3, "lines": 0.1, "tenants": 0.0, "tenant_domains": 0.0}, "rss2_mb": null, "t": "04:44:21"}
- S1: {"event": "end", "rss_mb": 1352.4, "data_mb": 101, "t": "04:45:48"}

### Second server rows (cpu seconds used during the level by each process)
- PT64: second_server {"on": true, "started": true, "healthz_s": 0.52, "pid2": 22619, "rss_mb": 26.6, "t": "00:55:48"}
- PT64: cpu_s_delta {'server1': 14.7, 'server2': 14.8}, rss server 2 42.6 MB, server 1 max 43.0 MB
- PT64: second_server {"on": false, "stopped": true, "stop_s": 0.1, "t": "00:56:27"}
- PT64L: second_server {"on": true, "started": true, "healthz_s": 0.52, "pid2": 22999, "rss_mb": 26.5, "t": "00:56:32"}
- PT64L: cpu_s_delta {'server1': 96.1, 'server2': 96.6}, rss server 2 54.8 MB, server 1 max 56.1 MB
- PT64L: second_server {"on": false, "stopped": true, "stop_s": 0.0, "t": "00:59:30"}
- PT64: second_server {"on": true, "started": true, "healthz_s": 0.52, "pid2": 4859, "rss_mb": 23.8, "t": "04:54:16"}
- PT64: cpu_s_delta {'server1': 22.1, 'server2': 20.5}, rss server 2 43.1 MB, server 1 max 44.4 MB
- PT64: second_server {"on": false, "stopped": true, "stop_s": 0.0, "t": "04:54:57"}
- PT64L: second_server {"on": true, "started": true, "healthz_s": 0.51, "pid2": 5106, "rss_mb": 24.2, "t": "04:55:01"}
- PT64L: cpu_s_delta {'server1': 125.0, 'server2': 126.1}, rss server 2 62.7 MB, server 1 max 57.9 MB
- PT64L: second_server {"on": false, "stopped": true, "stop_s": 0.0, "t": "04:58:02"}

### Branch operations (ontology proposal, branch list, diff, merge; seconds)
| session | records | round | propose | list branches | diff | merge | statuses (propose/list/diff/merge) |
|---|---|---|---|---|---|---|---|
| S1 | 999 | 1 | 0.03 | 0.01 | 0.27 | 0.04 | 201/200/200/200 |
| S1 | 999 | 2 | 0.03 | 0.01 | 0.28 | 0.02 | 201/200/200/200 |
| S1 | 6009 | 1 | 0.03 | 0.01 | 1.43 | 0.1 | 201/200/200/200 |
| S1 | 6009 | 2 | 0.02 | 0.01 | 1.62 | 0.14 | 201/200/200/200 |
| S1 | 8499 | 1 | 0.02 | 0.01 | 1.89 | 0.15 | 201/200/200/200 |
| S1 | 8499 | 2 | 0.01 | 0.01 | 1.99 | 0.15 | 201/200/200/200 |

### SQL probes (the store's own queries, EXPLAIN ANALYZE at the size reached)

S1 at 999 records:
- types: 0.044 s wall; Pack|2003 | CaptureProposal|1999 | Claim|1998 | Thread|1428 | Turn|1000 | IngestMarker|999 | Source|999 | ThreadSummary|375 | Scope|312 | Company|204 | Person|129 | Role|3 | 
- search_selective (one item word): 0.043 s wall; ERROR:  syntax error at or near "EXPLAIN" | LINE 1: ...-7353-8a36-1331aec66164'::uuid AND name = 'main') EXPLAIN (A... |                                                              ^ | 
- search_broad (marker, recorded, team): 0.039 s wall; ERROR:  syntax error at or near "EXPLAIN" | LINE 1: ...-7353-8a36-1331aec66164'::uuid AND name = 'main') EXPLAIN (A... |                                                              ^ | 
- whole type: count of live Claim nodes, newest versions: 0.048 s wall; 999 | 
- all nodes (what diff and merge load): count: 0.115 s wall; 6145 | 

S1 at 1000 records:
- types: 0.031 s wall; CaptureProposal|2035 | Pack|2003 | Claim|1998 | Thread|1520 | Turn|1043 | Source|1003 | IngestMarker|999 | ThreadSummary|375 | Scope|361 | Company|204 | Person|129 | FileItem|8 | 
- search_selective (one item word): 0.033 s wall; Planning Time: 0.965 ms; Execution Time: 0.135 ms
- search_broad (marker, recorded, team): 0.096 s wall; Planning Time: 1.444 ms; Execution Time: 48.590 ms
- whole type: count of live Claim nodes, newest versions: 0.043 s wall; 999 | 
- all nodes (what diff and merge load): count: 0.107 s wall; 6338 | 

S1 at 6009 records:
- types: 0.045 s wall; CaptureProposal|12057 | Claim|12018 | Pack|11263 | Thread|8756 | Turn|6055 | Source|6013 | IngestMarker|6009 | ThreadSummary|2346 | Scope|614 | Company|205 | Person|129 | FileItem|8 | 
- search_selective (one item word): 0.044 s wall; Planning Time: 1.620 ms; Execution Time: 1.059 ms
- search_broad (marker, recorded, team): 0.284 s wall; Planning Time: 1.060 ms; Execution Time: 241.096 ms
- whole type: count of live Claim nodes, newest versions: 0.075 s wall; 6009 | 
- all nodes (what diff and merge load): count: 0.342 s wall; 32151 | 

S1 at 6009 records:
- types: 0.064 s wall; CaptureProposal|12059 | Claim|12018 | Pack|11263 | Thread|8789 | Turn|6057 | Source|6014 | IngestMarker|6009 | ThreadSummary|2346 | Scope|645 | Company|205 | Person|129 | FileItem|10 | 
- search_selective (one item word): 0.045 s wall; Planning Time: 1.640 ms; Execution Time: 1.126 ms
- search_broad (marker, recorded, team): 0.398 s wall; Planning Time: 1.396 ms; Execution Time: 351.515 ms
- whole type: count of live Claim nodes, newest versions: 0.175 s wall; 6009 | 
- whole type with props, Source (loaded by every write transaction, graph/src/tx.rs 79): rows, bytes: 0.104 s wall; 6014|2259177 | 
- whole type with props, Scope (every write and read, `scopes_at`): rows, bytes: 0.051 s wall; 645|69448 | 
- all nodes (what diff and merge load): count: 0.354 s wall; 32220 | 

S1 at 8499 records:
- types: 0.067 s wall; Claim|16998 | Pack|15542 | CaptureProposal|12059 | Thread|8789 | Source|8504 | IngestMarker|8499 | Turn|6057 | Interview|5312 | ThreadSummary|2346 | Scope|645 | Company|205 | Person|129 | 
- search_selective (one item word): 0.044 s wall; Planning Time: 1.390 ms; Execution Time: 4.993 ms
- search_broad (marker, recorded, team): 0.372 s wall; Planning Time: 1.330 ms; Execution Time: 324.430 ms
- whole type: count of live Claim nodes, newest versions: 0.104 s wall; 8499 | 
- whole type with props, Source (loaded by every write transaction, graph/src/tx.rs 79): rows, bytes: 0.138 s wall; 8504|3208274 | 
- whole type with props, Scope (every write and read, `scopes_at`): rows, bytes: 0.04 s wall; 645|69448 | 
- all nodes (what diff and merge load): count: 0.418 s wall; 39773 | 

### Database size at snapshots (MB; relations are table + TOAST + indexes)
- PW1 at 0: database 13 MB, RSS 53.7 MB, free 20.4 GB, rows {'commits': 839, 'node_versions': 1271, 'edge_versions': 420, 'node_text': 1271, 'jobs': 0}, relations {'node_text(partitions)': 2.8, 'commits': 0.8, 'node_versions': 0.5, 'edge_versions': 0.4, 'usage_events': 0.3, 'sessions': 0.1, 'jobs': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PW8 at 0: database 17 MB, RSS 87.7 MB, free 20.3 GB, rows {'commits': 1561, 'node_versions': 3684, 'edge_versions': 1585, 'node_text': 3684, 'jobs': 0}, relations {'node_text(partitions)': 4.3, 'commits': 1.4, 'node_versions': 1.3, 'usage_events': 1.0, 'edge_versions': 0.8, 'jobs': 0.3, 'sessions': 0.1, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- PW64 at 0: database 13 MB, RSS 56.3 MB, free 19.8 GB, rows {'commits': 712, 'node_versions': 1801, 'edge_versions': 728, 'node_text': 1801, 'jobs': 0}, relations {'node_text(partitions)': 2.2, 'node_versions': 0.8, 'commits': 0.7, 'edge_versions': 0.5, 'usage_events': 0.4, 'jobs': 0.2, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PW256 at 0: database 10 MB, RSS 54.1 MB, free 19.8 GB, rows {'commits': 232, 'node_versions': 536, 'edge_versions': 71, 'node_text': 536, 'jobs': 3}, relations {'node_text(partitions)': 0.5, 'node_versions': 0.4, 'commits': 0.3, 'usage_events': 0.2, 'sessions': 0.1, 'edge_versions': 0.1, 'jobs': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PW64L at 0: database 20 MB, RSS 112.6 MB, free 19.7 GB, rows {'commits': 1970, 'node_versions': 4826, 'edge_versions': 2204, 'node_text': 4826, 'jobs': 0}, relations {'node_text(partitions)': 5.9, 'commits': 1.8, 'node_versions': 1.7, 'edge_versions': 1.1, 'usage_events': 0.9, 'sessions': 0.2, 'jobs': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PW256L at 0: database 12 MB, RSS 65.3 MB, free 18.6 GB, rows {'commits': 635, 'node_versions': 1600, 'edge_versions': 377, 'node_text': 1600, 'jobs': 0}, relations {'node_text(partitions)': 1.7, 'node_versions': 0.8, 'commits': 0.7, 'usage_events': 0.5, 'edge_versions': 0.4, 'jobs': 0.2, 'sessions': 0.2, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- PW1 at 0: database 13 MB, RSS 56.2 MB, free 18.7 GB, rows {'commits': 982, 'node_versions': 1499, 'edge_versions': 520, 'node_text': 1499, 'jobs': 0}, relations {'node_text(partitions)': 3.0, 'commits': 0.9, 'node_versions': 0.7, 'edge_versions': 0.3, 'usage_events': 0.3, 'jobs': 0.2, 'sessions': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0, 'branches': 0.0}
- PW8 at 0: database 20 MB, RSS 101.5 MB, free 18.7 GB, rows {'commits': 1888, 'node_versions': 4492, 'edge_versions': 1966, 'node_text': 4492, 'jobs': 0}, relations {'node_text(partitions)': 6.2, 'commits': 1.7, 'node_versions': 1.6, 'usage_events': 1.2, 'edge_versions': 0.9, 'sessions': 0.1, 'jobs': 0.1, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- PW64 at 0: database 13 MB, RSS 66.9 MB, free 18.8 GB, rows {'commits': 801, 'node_versions': 2045, 'edge_versions': 840, 'node_text': 2045, 'jobs': 0}, relations {'node_text(partitions)': 2.5, 'commits': 0.8, 'node_versions': 0.8, 'edge_versions': 0.5, 'usage_events': 0.4, 'jobs': 0.2, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PW256 at 0: database 10 MB, RSS 53.9 MB, free 18.8 GB, rows {'commits': 229, 'node_versions': 530, 'edge_versions': 71, 'node_text': 530, 'jobs': 2}, relations {'node_text(partitions)': 0.5, 'commits': 0.3, 'node_versions': 0.3, 'usage_events': 0.2, 'sessions': 0.2, 'edge_versions': 0.1, 'jobs': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0, 'branches': 0.0}
- PW64L at 0: database 20 MB, RSS 116.1 MB, free 12.4 GB, rows {'commits': 2059, 'node_versions': 5035, 'edge_versions': 2306, 'node_text': 5035, 'jobs': 0}, relations {'node_text(partitions)': 5.5, 'node_versions': 1.8, 'commits': 1.7, 'edge_versions': 1.2, 'usage_events': 0.9, 'jobs': 0.4, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PW256L at 0: database 12 MB, RSS 66.4 MB, free 12.3 GB, rows {'commits': 612, 'node_versions': 1528, 'edge_versions': 342, 'node_text': 1528, 'jobs': 0}, relations {'node_text(partitions)': 1.5, 'commits': 0.7, 'node_versions': 0.6, 'usage_events': 0.5, 'edge_versions': 0.4, 'jobs': 0.2, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PX8 at 0: database 19 MB, RSS 98.0 MB, free 12.4 GB, rows {'commits': 1857, 'node_versions': 4393, 'edge_versions': 1921, 'node_text': 4393, 'jobs': 0}, relations {'node_text(partitions)': 5.1, 'commits': 1.6, 'node_versions': 1.5, 'usage_events': 1.2, 'edge_versions': 0.9, 'jobs': 0.3, 'sessions': 0.1, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- PX64 at 0: database 13 MB, RSS 66.0 MB, free 12.4 GB, rows {'commits': 709, 'node_versions': 1798, 'edge_versions': 728, 'node_text': 1798, 'jobs': 0}, relations {'node_text(partitions)': 2.1, 'node_versions': 0.7, 'commits': 0.7, 'edge_versions': 0.5, 'usage_events': 0.4, 'jobs': 0.2, 'sessions': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0, 'branches': 0.0}
- PX256 at 0: database 10 MB, RSS 53.6 MB, free 12.4 GB, rows {'commits': 218, 'node_versions': 512, 'edge_versions': 76, 'node_text': 515, 'jobs': 4}, relations {'node_text(partitions)': 0.5, 'node_versions': 0.4, 'commits': 0.3, 'usage_events': 0.2, 'sessions': 0.1, 'edge_versions': 0.1, 'jobs': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PX8p at 0: database 18 MB, RSS 87.8 MB, free 12.6 GB, rows {'commits': 1684, 'node_versions': 3959, 'edge_versions': 1712, 'node_text': 3959, 'jobs': 0}, relations {'node_text(partitions)': 5.0, 'commits': 1.5, 'node_versions': 1.4, 'usage_events': 1.1, 'edge_versions': 0.8, 'jobs': 0.4, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PW1 at 0: database 14 MB, RSS 57.6 MB, free 20.9 GB, rows {'commits': 1051, 'node_versions': 1632, 'edge_versions': 596, 'node_text': 1632, 'jobs': 0}, relations {'node_text(partitions)': 3.0, 'commits': 1.0, 'node_versions': 0.6, 'edge_versions': 0.4, 'usage_events': 0.4, 'jobs': 0.1, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PW8 at 0: database 20 MB, RSS 43.5 MB, free 20.9 GB, rows {'commits': 1982, 'node_versions': 4662, 'edge_versions': 2017, 'node_text': 4662, 'jobs': 0}, relations {'node_text(partitions)': 5.8, 'commits': 1.7, 'node_versions': 1.6, 'usage_events': 1.3, 'edge_versions': 0.9, 'jobs': 0.3, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PW64 at 0: database 14 MB, RSS 65.6 MB, free 20.9 GB, rows {'commits': 858, 'node_versions': 2168, 'edge_versions': 896, 'node_text': 2168, 'jobs': 0}, relations {'node_text(partitions)': 2.5, 'commits': 0.9, 'node_versions': 0.8, 'edge_versions': 0.6, 'usage_events': 0.4, 'jobs': 0.2, 'sessions': 0.2, 'tenants': 0.0, 'tenant_domains': 0.0, 'branches': 0.0}
- PW256 at 0: database 10 MB, RSS 53.9 MB, free 20.9 GB, rows {'commits': 266, 'node_versions': 605, 'edge_versions': 70, 'node_text': 605, 'jobs': 2}, relations {'node_text(partitions)': 0.6, 'commits': 0.4, 'node_versions': 0.4, 'usage_events': 0.3, 'sessions': 0.1, 'edge_versions': 0.1, 'jobs': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0, 'branches': 0.0}
- PW64L at 0: database 23 MB, RSS 128.7 MB, free 20.9 GB, rows {'commits': 2481, 'node_versions': 6108, 'edge_versions': 2830, 'node_text': 6108, 'jobs': 0}, relations {'node_text(partitions)': 7.5, 'node_versions': 2.1, 'commits': 2.1, 'edge_versions': 1.4, 'usage_events': 1.1, 'jobs': 0.2, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PW256L at 0: database 13 MB, RSS 64.0 MB, free 20.8 GB, rows {'commits': 655, 'node_versions': 1664, 'edge_versions': 408, 'node_text': 1664, 'jobs': 0}, relations {'node_text(partitions)': 1.8, 'node_versions': 0.7, 'commits': 0.7, 'usage_events': 0.5, 'edge_versions': 0.4, 'jobs': 0.1, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PT64 at 0: database 9 MB, RSS 32.5 MB, free 12.5 GB, rows None, relations {'node_text(partitions)': 0.2, 'node_versions': 0.2, 'commits': 0.2, 'sessions': 0.1, 'edge_versions': 0.1, 'jobs': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0, 'usage_events': 0.0, 'branches': 0.0}
- PT64 at 0: database 13 MB, RSS 67.5 MB, free 12.5 GB, rows {'commits': 778, 'node_versions': 2039, 'edge_versions': 858, 'node_text': 2039, 'jobs': 0}, relations {'node_text(partitions)': 2.5, 'node_versions': 0.8, 'commits': 0.8, 'usage_events': 0.5, 'edge_versions': 0.5, 'jobs': 0.2, 'sessions': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0, 'branches': 0.0}
- PT64L at 0: database 9 MB, RSS 32.5 MB, free 12.6 GB, rows None, relations {'node_versions': 0.2, 'node_text(partitions)': 0.2, 'commits': 0.2, 'sessions': 0.1, 'edge_versions': 0.1, 'jobs': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0, 'usage_events': 0.0, 'branches': 0.0}
- PT64L at 0: database 22 MB, RSS 134.9 MB, free 12.5 GB, rows {'commits': 2102, 'node_versions': 5739, 'edge_versions': 2839, 'node_text': 5739, 'jobs': 0}, relations {'node_text(partitions)': 6.2, 'node_versions': 2.0, 'commits': 1.9, 'edge_versions': 1.4, 'usage_events': 1.4, 'jobs': 0.4, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- PT64 at 0: database 9 MB, RSS 31.7 MB, free 20.9 GB, rows None, relations {'node_text(partitions)': 0.2, 'node_versions': 0.2, 'commits': 0.2, 'sessions': 0.1, 'edge_versions': 0.1, 'jobs': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0, 'usage_events': 0.0, 'branches': 0.0}
- PT64 at 0: database 15 MB, RSS 81.7 MB, free 20.9 GB, rows {'commits': 903, 'node_versions': 2569, 'edge_versions': 1188, 'node_text': 2569, 'jobs': 0}, relations {'node_text(partitions)': 3.2, 'node_versions': 1.1, 'commits': 1.1, 'edge_versions': 0.8, 'usage_events': 0.7, 'jobs': 0.3, 'sessions': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0, 'branches': 0.0}
- PT64L at 0: database 9 MB, RSS 31.0 MB, free 20.9 GB, rows None, relations {'node_versions': 0.2, 'node_text(partitions)': 0.2, 'commits': 0.1, 'sessions': 0.1, 'edge_versions': 0.1, 'jobs': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0, 'usage_events': 0.0, 'branches': 0.0}
- PT64L at 0: database 25 MB, RSS 147.2 MB, free 20.9 GB, rows {'commits': 2767, 'node_versions': 7088, 'edge_versions': 3453, 'node_text': 7088, 'jobs': 0}, relations {'node_text(partitions)': 7.7, 'node_versions': 2.4, 'commits': 2.4, 'usage_events': 1.8, 'edge_versions': 1.5, 'jobs': 0.7, 'sessions': 0.1, 'branches': 0.1, 'lines': 0.1, 'tenants': 0.0}
- S1 at 999: database 34 MB, RSS 203.0 MB, free 21.0 GB, rows {'commits': 4957, 'node_versions': 11450, 'edge_versions': 5125, 'node_text': 11450, 'jobs': 0}, relations {'node_text(partitions)': 12.6, 'commits': 4.0, 'node_versions': 3.8, 'usage_events': 3.2, 'edge_versions': 1.9, 'jobs': 0.2, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 999: database 35 MB, RSS 182.4 MB, free 21.0 GB, rows {'commits': 4957, 'node_versions': 11450, 'edge_versions': 5125, 'node_text': 11450, 'jobs': 0}, relations {'node_text(partitions)': 12.6, 'commits': 4.0, 'usage_events': 3.9, 'node_versions': 3.8, 'edge_versions': 1.9, 'jobs': 0.2, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 999: database 36 MB, RSS 168.1 MB, free 21.0 GB, rows {'commits': 5060, 'node_versions': 11696, 'edge_versions': 5172, 'node_text': 11696, 'jobs': 0}, relations {'node_text(partitions)': 12.9, 'usage_events': 4.1, 'commits': 4.1, 'node_versions': 3.9, 'edge_versions': 2.0, 'jobs': 0.2, 'sessions': 0.1, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 6009: database 162 MB, RSS 1070.0 MB, free 20.8 GB, rows {'commits': 27979, 'node_versions': 65491, 'edge_versions': 30224, 'node_text': 65491, 'jobs': 0}, relations {'node_text(partitions)': 77.6, 'commits': 21.1, 'node_versions': 20.9, 'usage_events': 19.5, 'edge_versions': 11.0, 'jobs': 3.0, 'sessions': 0.2, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 6009: database 160 MB, RSS 1070.8 MB, free 20.8 GB, rows {'commits': 27979, 'node_versions': 65491, 'edge_versions': 30224, 'node_text': 65491, 'jobs': 0}, relations {'node_text(partitions)': 77.6, 'commits': 21.1, 'node_versions': 20.9, 'usage_events': 19.8, 'edge_versions': 11.0, 'jobs': 0.7, 'sessions': 0.2, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 6009: database 160 MB, RSS 1070.8 MB, free 20.8 GB, rows {'commits': 28012, 'node_versions': 65558, 'edge_versions': 30225, 'node_text': 65558, 'jobs': 1}, relations {'node_text(partitions)': 77.7, 'commits': 21.1, 'node_versions': 21.0, 'usage_events': 19.8, 'edge_versions': 11.0, 'jobs': 0.7, 'sessions': 0.2, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 6639: database 175 MB, RSS 201.2 MB, free 20.8 GB, rows None, relations {'node_text(partitions)': 87.4, 'commits': 23.3, 'node_versions': 22.6, 'usage_events': 20.4, 'edge_versions': 12.3, 'jobs': 0.7, 'sessions': 0.2, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 7359: database 193 MB, RSS 1151.8 MB, free 20.7 GB, rows None, relations {'node_text(partitions)': 98.2, 'commits': 25.8, 'node_versions': 24.6, 'usage_events': 21.3, 'edge_versions': 13.8, 'jobs': 0.7, 'sessions': 0.2, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 8499: database 219 MB, RSS 1231.8 MB, free 20.7 GB, rows {'commits': 37937, 'node_versions': 85114, 'edge_versions': 42677, 'node_text': 85114, 'jobs': 0}, relations {'node_text(partitions)': 114.7, 'commits': 29.0, 'node_versions': 27.5, 'usage_events': 22.7, 'edge_versions': 15.5, 'jobs': 0.7, 'sessions': 0.2, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 8499: database 219 MB, RSS 1170.4 MB, free 20.7 GB, rows {'commits': 37937, 'node_versions': 85114, 'edge_versions': 42677, 'node_text': 85114, 'jobs': 0}, relations {'node_text(partitions)': 114.7, 'commits': 29.0, 'node_versions': 27.5, 'usage_events': 23.0, 'edge_versions': 15.5, 'jobs': 0.7, 'sessions': 0.2, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 8499: database 219 MB, RSS 1170.7 MB, free 20.7 GB, rows {'commits': 37956, 'node_versions': 85152, 'edge_versions': 42677, 'node_text': 85152, 'jobs': 0}, relations {'node_text(partitions)': 114.7, 'commits': 29.0, 'node_versions': 27.5, 'usage_events': 23.0, 'edge_versions': 15.5, 'jobs': 0.7, 'sessions': 0.3, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 8499: database 219 MB, RSS 134.0 MB, free 20.7 GB, rows None, relations {'node_text(partitions)': 114.7, 'commits': 29.0, 'node_versions': 27.5, 'usage_events': 23.0, 'edge_versions': 15.5, 'jobs': 0.7, 'sessions': 0.3, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 8499: database 220 MB, RSS 1359.8 MB, free 20.7 GB, rows {'commits': 38150, 'node_versions': 85534, 'edge_versions': 42851, 'node_text': 85534, 'jobs': 0}, relations {'node_text(partitions)': 115.3, 'commits': 29.2, 'node_versions': 27.5, 'usage_events': 23.2, 'edge_versions': 15.5, 'jobs': 0.7, 'sessions': 0.3, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 8499: database 221 MB, RSS 1151.9 MB, free 20.7 GB, rows {'commits': 38347, 'node_versions': 86003, 'edge_versions': 43067, 'node_text': 86003, 'jobs': 0}, relations {'node_text(partitions)': 115.9, 'commits': 29.4, 'node_versions': 27.6, 'usage_events': 23.4, 'edge_versions': 15.7, 'jobs': 0.8, 'sessions': 0.3, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 8574: database 223 MB, RSS 1182.4 MB, free 20.7 GB, rows {'commits': 38556, 'node_versions': 86482, 'edge_versions': 43290, 'node_text': 86482, 'jobs': 0}, relations {'node_text(partitions)': 116.6, 'commits': 29.6, 'node_versions': 27.7, 'usage_events': 23.5, 'edge_versions': 15.8, 'jobs': 0.8, 'sessions': 0.3, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}
- S1 at 8617: database 222 MB, RSS 152.5 MB, free 20.7 GB, rows None, relations {'node_text(partitions)': 116.6, 'commits': 29.6, 'node_versions': 27.7, 'usage_events': 23.5, 'edge_versions': 15.8, 'jobs': 0.7, 'sessions': 0.3, 'lines': 0.1, 'tenants': 0.0, 'tenant_domains': 0.0}

### Privacy read-back (every verify of every row: acknowledged writes read back as their author or admin, as a second person, broad searches by five people)
- read-backs: 44, acknowledged writes read back: 17167, leaks: 0, missing: 0
