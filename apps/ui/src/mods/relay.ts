// The app's relay for a mod (spec 0120): the only place a host call becomes an API request.
//
// It is built from the app's own `api` client, which holds the session (cookie or in-memory dev token).
// The gate hands this port nothing but validated arguments, and a mod never gets a reference to it, to
// `api` or to anything with a header. Results are reshaped to the small types in `capabilities.ts`, so
// extra fields of a response (and anything like a link with a token) do not pass.

import { ApiError, api } from "../api";
import type { AskEvent, NodeJson } from "../api";
import type { Answer, FileInfo, FileText, ModApiPort, RecordView, SearchHit } from "./capabilities";

const TITLE_KEYS = ["name", "title", "text", "statement", "summary", "label"] as const;

function titleOf(n: NodeJson): string {
  for (const k of TITLE_KEYS) {
    const v = n.props[k];
    if (typeof v === "string" && v !== "") return v.slice(0, 200);
  }
  return n.id;
}

export const relay: ModApiPort = {
  async search(query, limit) {
    const nodes = await api.searchNodes(query, limit);
    return nodes.map((n): SearchHit => ({ id: n.id, type: n.type, title: titleOf(n), score: n.score }));
  },
  async readRecord(id) {
    try {
      const v = await api.node(id);
      const links: RecordView["links"] = [
        ...v.edges.out.map((e) => ({ type: e.type, direction: "out" as const, id: e.other.id, other_type: e.other.type })),
        ...v.edges.in.map((e) => ({ type: e.type, direction: "in" as const, id: e.other.id, other_type: e.other.type })),
      ];
      return { id: v.node.id, type: v.node.type, props: v.node.props, links };
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) return null;
      throw e;
    }
  },
  async listFiles(query) {
    const page = await api.files({ q: query === "" ? undefined : query, limit: 50 });
    return page.items.map((i): FileInfo => ({ id: i.id, name: i.name, mime: i.mime, size: i.size }));
  },
  async readFile(id) {
    const [meta, text] = await Promise.all([api.file(id), api.fileText(id)]);
    return { id, name: meta.name, text: text.text ?? "" } satisfies FileText;
  },
  async ask(question) {
    let out: Answer | null = null;
    let failure: string | null = null;
    const onEvent = (e: AskEvent) => {
      if (e.event === "answer") out = { text: e.data.text, citations: e.data.citations.length };
      else if (e.event === "unanswered" || e.event === "noted") out = { text: e.data.text, citations: 0 };
      else if (e.event === "error") failure = e.data.error;
    };
    await api.ask(question, [], onEvent);
    if (failure !== null) throw new Error(failure);
    if (out === null) throw new Error("the assistant gave no answer");
    return out;
  },
  async saveNote(text) {
    const m = await api.addMemory("working_context", text);
    return { id: m.id };
  },
  async fetch() {
    // The page's content-security policy is `connect-src 'self'`, so this build cannot reach another host.
    // The native module (a later item) relays declared hosts; until then a declared host gets this answer.
    throw new Error("network requests are not available in this build");
  },
};
