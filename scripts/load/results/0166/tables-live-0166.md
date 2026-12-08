| row | clients | ok a second (n) | p50 / p95 s | chat ask half: a second, p50 / p95 s | SQL xacts a request | server CPU % | claims stored after load s / packs fresh s (jobs queued at the end of the load) | missing / leaks | worker jobs a second |
|---|---|---|---|---|---|---|---|---|---|
| live-reads: search | 8 | 158.45 (3169) | 0.0563 / 0.073 | -, - / - | 112 | 148.0 | - / - (-) | - / - | - |
| live-reads: search | 64 | 207.81 (4156) | 0.3577 / 0.4277 | -, - / - | 109 | 181.1 | - / - (-) | - / - | - |
| live-reads: ask | 8 | 29.55 (591) | 0.2673 / 0.3234 | -, - / - | 482 | 136.3 | - / - (-) | - / - | - |
| live-reads: ask | 64 | 31.6 (632) | 2.0196 / 2.4926 | -, - / - | 471 | 146.7 | - / - (-) | - / - | - |
| live-save8: write_save | 8 | 97.08 (1165) | 0.047 / 0.1179 | -, - / - | 65 | 166.0 | 31.0 / 39.2 (1434) | 0 / 0 | 46.3 |
| live-chat8: write_chat | 8 | 29.75 (595) | 0.0316 / 0.0552 | 29.7, 0.1186 / 0.6653 | 347 | 180.1 | 20.7 / 47.4 (1358) | 0 / 0 | 65.6 |
| live-keepup: write_save | 8 | 19.63 (1178) | 0.0246 / 0.0934 | -, - / - | 42 | 128.9 | 24.8 / 41.3 (1221) | 0 / 0 | 49.2 |
| live-keepup0: write_save | 8 | 19.65 (1179) | 0.0244 / 0.093 | -, - / - | 46 | 126.1 | 58.8 / 58.8 (1210) | 0 / 0 | 20.6 |
| live-keepup8: write_save | 8 | 7.47 (448) | 0.0225 / 0.1001 | -, - / - | 54 | 123.9 | 22.7 / 27.8 (429) | 0 / 0 | 18.9 |
| live-keepup-np: write_save | 8 | 19.67 (1180) | 0.0233 / 0.0955 | -, - / - | 43 | 126.1 | 26.9 / 39.3 (1216) | 0 / 0 | 45.2 |

server log counts:
- live-reads: 
- live-save8: head_moved_again_and_again 2, head_moved_reruns 202, ingest_groups 121, job_failed 1, summary_failed 2, summary_failed:store 2
- live-chat8: head_moved_again_and_again 1, head_moved_reruns 130, ingest_groups 60, summary_failed 1, summary_failed:store 1
- live-askdelay: ingest_groups 3
- live-keepup: head_moved_reruns 6, ingest_groups 89
- live-keepup0: head_moved_reruns 7, ingest_groups 91
- live-keepup8: head_moved_reruns 16, ingest_groups 40
- live-keepup-np: head_moved_reruns 9, ingest_groups 89, summary_failed 1, summary_failed:store 1
