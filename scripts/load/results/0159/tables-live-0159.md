| row | clients | ok a second (n) | p50 / p95 s | chat ask half: a second, p50 / p95 s | SQL xacts a request | server CPU % | queue empty after load s (jobs queued) | missing / leaks | worker jobs a second |
|---|---|---|---|---|---|---|---|---|---|
| live-reads: search | 8 | 162.85 (3257) | 0.0545 / 0.0697 | -, - / - | 110 | 162.2 | - (-) | - / - | - |
| live-reads: search | 64 | 188.5 (3770) | 0.3944 / 0.4764 | -, - / - | 108 | 177.1 | - (-) | - / - | - |
| live-reads: ask | 8 | 19.15 (383) | 0.4137 / 0.4886 | -, - / - | 483 | 94.1 | - (-) | - / - | - |
| live-reads: ask | 64 | 21.6 (432) | 2.9362 / 3.7388 | -, - / - | 473 | 107.1 | - (-) | - / - | - |
| live-chat8: write_chat | 8 | 25.8 (516) | 0.0372 / 0.0722 | 25.9, 0.1335 / 0.7227 | 349 | 167.5 | 60.9 (1194) | 0 / 0 | 19.6 |
| live-save8: write_save | 8 | 98.76 (1185) | 0.0463 / 0.1292 | -, - / - | 62 | 153.9 | 125.8 (1401) | 0 / 0 | 11.1 |
| live-save32: write_save | 32 | 52.67 (632) | 0.412 / 1.5773 | -, - / - | 194 | 201.2 | 60.9 (746) | 0 / 0 | 12.2 |

server log counts:
- live-reads: 
- live-chat8: head_moved_again_and_again 1, head_moved_reruns 104, ingest_groups 61, summary_failed 1, summary_failed:store 1
- live-save8: head_moved_again_and_again 1, head_moved_reruns 181, ingest_groups 101, summary_failed 2, summary_failed:store 2
- live-save32: head_moved_again_and_again 2, head_moved_reruns 282, ingest_groups 56, job_failed 1, summary_failed 135, summary_failed:store 135
