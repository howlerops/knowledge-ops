| row | clients | ok a second (n) | p50 / p95 s | chat ask half: a second, p50 / p95 s | SQL xacts a request | server CPU % | queue empty after load s (jobs queued) | missing / leaks | worker jobs a second |
|---|---|---|---|---|---|---|---|---|---|
| live-reads: search | 8 | 155.65 (3113) | 0.0571 / 0.0748 | -, - / - | 109 | 157.3 | - (-) | - / - | - |
| live-reads: search | 64 | 200.3 (4006) | 0.3714 / 0.4562 | -, - / - | 109 | 180.1 | - (-) | - / - | - |
| live-reads: ask | 8 | 24.35 (487) | 0.3251 / 0.3936 | -, - / - | 485 | 121.0 | - (-) | - / - | - |
| live-reads: ask | 64 | 24.3 (486) | 2.5202 / 3.1777 | -, - / - | 495 | 136.5 | - (-) | - / - | - |
| live-chat8: write_chat | 8 | 28.6 (572) | 0.0346 / 0.0702 | 28.55, 0.1278 / 0.5533 | 332 | 175.1 | 39.2 (1307) | 0 / 0 | 33.3 |
| live-save8: write_save | 8 | 99.17 (1190) | 0.0476 / 0.1127 | -, - / - | 68 | 163.0 | 80.4 (1435) | 0 / 0 | 17.8 |

server log counts:
- live-reads: 
- live-chat8: head_moved_again_and_again 1, head_moved_reruns 104, ingest_groups 64, summary_failed 1, summary_failed:store 1
- live-save8: head_moved_again_and_again 2, head_moved_reruns 201, ingest_groups 123, job_failed 1, summary_failed 1, summary_failed:store 1
