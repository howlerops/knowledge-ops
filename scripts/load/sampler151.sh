#!/bin/bash
# Spec 0151. Samples pg_activity of the load database every 0.3 s into FILE, one psql call per sample. Lines are `TAG|HH:MM:SS.s|a|b|statement`:
#   A|time|age_s|wait_type/wait_event|statement        active statements (cut at 600 characters, whitespace squeezed)
#   T|time|age_s|-|statement                           backends `idle in transaction` (the last statement they ran, cut at 300): a connection held while the server works
#   C|time|n|state|wait_type/wait_event                one row per (state, wait event) of the database's backends: how many connections are in use and what they wait on
# Runs until the file STOP exists. Never prints the database URL. usage: sampler151.sh FILE STOPFILE DB PORT
out="$1"; stop="$2"; db="$3"; port="$4"
while [ ! -e "$stop" ]; do
  psql -h 127.0.0.1 -p "$port" -U ko "$db" -tA -F '|' -c "
select 'A', to_char(statement_timestamp(),'HH24:MI:SS.MS'), round(extract(epoch from clock_timestamp()-query_start)::numeric,3)::text, coalesce(wait_event_type,'-')||'/'||coalesce(wait_event,'-'), left(regexp_replace(query,'\s+',' ','g'),600)
  from pg_stat_activity where datname='$db' and state='active' and pid<>pg_backend_pid()
union all
select 'T', to_char(statement_timestamp(),'HH24:MI:SS.MS'), round(extract(epoch from clock_timestamp()-state_change)::numeric,3)::text, '-', left(regexp_replace(query,'\s+',' ','g'),300)
  from pg_stat_activity where datname='$db' and state='idle in transaction' and pid<>pg_backend_pid()
union all
select 'C', to_char(statement_timestamp(),'HH24:MI:SS.MS'), count(*)::text, coalesce(state,'-'), coalesce(wait_event_type,'-')||'/'||coalesce(wait_event,'-')
  from pg_stat_activity where datname='$db' and pid<>pg_backend_pid() group by state, wait_event_type, wait_event" >> "$out" 2>/dev/null
  sleep 0.3
done
