#!/bin/bash
# Samples pg_stat_activity of the load database every 0.3 s into FILE: lines `HH:MM:SS.s|age_s|statement` (statement cut at 600 characters,
# whitespace squeezed). Runs until the file STOP exists. Never prints the database URL. usage: sampler147.sh FILE STOPFILE DB PORT
out="$1"; stop="$2"; db="$3"; port="$4"
while [ ! -e "$stop" ]; do
  psql -h 127.0.0.1 -p "$port" -U ko "$db" -tA -F '|' -c "select to_char(clock_timestamp(),'HH24:MI:SS.MS'), round(extract(epoch from clock_timestamp()-query_start)::numeric,3), left(regexp_replace(query,'\s+',' ','g'),600) from pg_stat_activity where datname='$db' and state='active' and pid<>pg_backend_pid()" >> "$out" 2>/dev/null
  sleep 0.3
done
