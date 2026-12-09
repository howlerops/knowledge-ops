-- Spike 0177: packs behind at the end of a row (see behind178.py). A pack is behind when a cited claim is no longer eligible, or an eligible claim it does not cite would be selected
-- (the pack has room, or the claim's belief is above the lowest cited). Eligible: an active claim of the pack's target (tenant: all; node: its subject; type: subject of that type), belief >= 0.2, no confidential claim for the open profile.
with latest as (select distinct on (node_id) node_id, seq, props from node_text where ty='Pack' order by node_id, seq desc),
 cl as (select distinct on (node_id) node_id, seq, props from node_text where ty='Claim' order by node_id, seq desc),
 ok as (select node_id, props->>'subject' subj, (props->>'belief')::float8 bel, (props->>'confidential')::boolean conf from cl where props->>'status'='active'),
 sty as (select distinct on (node_id) node_id, ty from node_text order by node_id, seq desc),
 p as (select l.node_id pid, l.props, case when jsonb_typeof(l.props->'target')='string' then l.props->>'target' else (select k from jsonb_object_keys(l.props->'target') k limit 1) end kind,
        l.props->'target'->>'node' tnode, l.props->'target'->>'type' ttype, (jsonb_array_length(l.props->'label_set')=0) open_ from latest l),
 cand as (select p.pid, ok.node_id cid, ok.bel from p join ok on (case p.kind when 'tenant' then true when 'node' then ok.subj = p.tnode when 'type' then exists (select 1 from sty where sty.node_id = ok.subj::uuid and sty.ty = p.ttype) else false end)
          and ok.bel >= 0.2 and (not p.open_ or not ok.conf)),
 cit as (select p.pid, p.kind, array(select (x)::uuid from jsonb_array_elements_text(p.props->'citations') x) ids from p),
 stat as (select cit.pid, cit.kind, cardinality(cit.ids) nc,
    (select count(*) from unnest(cit.ids) c where not exists (select 1 from cand where cand.pid = cit.pid and cand.cid = c)) gone,
    (select min(cand.bel) from cand where cand.pid = cit.pid and cand.cid = any(cit.ids)) minbel
  from cit)
select stat.kind, count(*),
  sum((gone > 0 or exists (select 1 from cand where cand.pid = stat.pid and cand.cid <> all(array(select c from cit, unnest(cit.ids) c where cit.pid = stat.pid)) and (nc < 40 or cand.bel > coalesce(minbel, -1))))::int)
from stat group by stat.kind order by 1;
