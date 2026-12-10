#!/usr/bin/env python3
"""Spike 0138: candidate 2 with word counts that are wrong on purpose. usage: stale.py SCHEMA MAXQ"""
import os, sys
import run

schema, maxq = sys.argv[1], int(sys.argv[2])
variants = {
    "df_exact": "TRUNCATE word_df; INSERT INTO word_df SELECT tenant, w, count(*) FROM node_text, unnest(tokens) w GROUP BY tenant, w; INSERT INTO word_df SELECT tenant, '', count(*) FROM node_text GROUP BY tenant;",
    "df_from_1pct_sample": "TRUNCATE word_df; INSERT INTO word_df SELECT tenant, w, count(*)*100 FROM node_text TABLESAMPLE SYSTEM (1) REPEATABLE (1), unnest(tokens) w GROUP BY tenant, w; INSERT INTO word_df SELECT tenant, '', count(*) FROM node_text GROUP BY tenant;",
    "df_empty": "TRUNCATE word_df; INSERT INTO word_df SELECT tenant, '', count(*) FROM node_text GROUP BY tenant;",
    "df_reversed": "TRUNCATE word_df; INSERT INTO word_df SELECT tenant, w, 1000000 - count(*) FROM node_text, unnest(tokens) w GROUP BY tenant, w; INSERT INTO word_df SELECT tenant, '', count(*) FROM node_text GROUP BY tenant;",
}
for name, sql in list(variants.items()) + [("df_exact_restored", variants["df_exact"])]:
    run.psql_script(f"SET search_path = {schema};\n{sql}\nVACUUM ANALYZE word_df;\n", schema)
    os.environ["LABEL138"] = name
    for qk in ("whole", "short"):
        r = run.bench(schema, "exact_step", qk, 8, 3, 10, maxq)
        print(name, qk, "n=%d" % r["n_queries"], r["passes"][0], "k=%.2f rounds=%.2f" % (r["k_mean"], r["rounds_mean"]), flush=True)
