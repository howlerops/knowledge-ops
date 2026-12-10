// Pure helpers for showing text that may be Markdown (spec 0198): which link is safe to open, how to cut a long
// text into pages without cutting a code block in two, how to read a small CSV, and what kind of file a text came from.
// Nothing here parses Markdown: nsh's `TextView` does that, in Rust. These only decide what to hand it.

/** A link a person may open: the scheme is one of four, the address has no spaces and no user name in it. */
export interface SafeLink {
  href: string;
  /** What to show: the host for a web address, the address for a mail or phone link. */
  where: string;
  kind: "web" | "mail" | "tel";
}

/**
 * The link as it may be opened, or null. Only `http:`, `https:`, `mailto:` and `tel:` pass: never `javascript:`,
 * `data:`, `file:` or anything of the app's own, never a relative path or a `#anchor` (stored text must not steer the
 * app), never an address with white space or control characters, and never `https://name@host` (a look-alike).
 */
export function safeLink(raw: string): SafeLink | null {
  const url = (raw ?? "").trim();
  if (url === "" || url.length > 2000) return null;
  // eslint-disable-next-line no-control-regex
  if (/[\s\u0000-\u001f\u007f-\u009f\u200b-\u200f\u2028-\u202e\u2066-\u2069]/.test(url)) return null;
  const web = /^(https?):\/\/([^/?#]*)(.*)$/i.exec(url);
  if (web) {
    const authority = web[2];
    if (authority === "" || authority.includes("@") || authority.includes("\\")) return null;
    const host = authority.replace(/:\d*$/, "");
    if (host === "" || !/^[a-z0-9.[\]:-]+$/i.test(host)) return null;
    return { href: url, where: authority.toLowerCase(), kind: "web" };
  }
  const mail = /^mailto:([^?#]+)(?:[?#].*)?$/i.exec(url);
  if (mail && /^[^@,;<>"]+@[^@,;<>"]+$/.test(mail[1])) return { href: url, where: mail[1], kind: "mail" };
  const tel = /^tel:(\+?[0-9().-]{3,30})$/i.exec(url);
  if (tel) return { href: url, where: tel[1], kind: "tel" };
  return null;
}

// --- Cutting a long text -------------------------------------------------------------------------------

/**
 * The start of `text`: at most `maxLines` lines and `maxChars` characters, cut after a blank line outside a code fence when
 * there is one in the last third, else at a line end. Returns the whole text when it fits.
 */
export function cutText(text: string, maxLines: number, maxChars: number): string {
  if (text.length <= maxChars && countLines(text, maxLines + 1) <= maxLines) return text;
  let fence: string | null = null;
  let lines = 0;
  let at = 0;
  let lastBlank = -1;
  while (at < text.length) {
    let end = text.indexOf("\n", at);
    const next = end < 0 ? text.length : end + 1;
    if (end < 0) end = text.length;
    if (lines + 1 > maxLines || next > maxChars) {
      // This line does not fit. A single line longer than the limit is cut inside it, so a minified file shows too.
      if (at === 0) return text.slice(0, Math.min(maxChars, text.length));
      break;
    }
    const line = text.slice(at, end);
    const m = /^\s{0,3}(`{3,}|~{3,})/.exec(line);
    if (m) {
      if (fence === null) fence = m[1][0];
      else if (m[1][0] === fence) fence = null;
    } else if (fence === null && line.trim() === "") {
      lastBlank = next;
    }
    lines += 1;
    at = next;
  }
  const limit = Math.min(at, text.length);
  if (lastBlank > 0 && lastBlank >= limit * 0.66) return text.slice(0, lastBlank);
  return text.slice(0, limit);
}

function countLines(text: string, upTo: number): number {
  let n = 1;
  let at = -1;
  while (n < upTo && (at = text.indexOf("\n", at + 1)) >= 0) n += 1;
  return n;
}

/** How many lines `text` has (a trailing newline does not add one). */
export function lineCount(text: string): number {
  if (text === "") return 0;
  let n = 1;
  let at = -1;
  while ((at = text.indexOf("\n", at + 1)) >= 0) n += 1;
  return text.endsWith("\n") ? n - 1 : n;
}

// --- What a file's text is -----------------------------------------------------------------------------

export type TextKind = "markdown" | "csv" | "code" | "text";

const CODE_LANGUAGES: Record<string, string> = {
  json: "json", jsonc: "json", yaml: "yaml", yml: "yaml", toml: "toml", xml: "xml", html: "html", htm: "html", css: "css",
  js: "javascript", mjs: "javascript", cjs: "javascript", jsx: "jsx", ts: "typescript", tsx: "tsx", py: "python", rs: "rust",
  go: "go", java: "java", c: "c", h: "c", cpp: "cpp", cc: "cpp", cs: "csharp", rb: "ruby", php: "php", sh: "bash", bash: "bash",
  zsh: "bash", sql: "sql", ini: "ini", swift: "swift", kt: "kotlin", diff: "diff", patch: "diff", lua: "lua",
};

const extensionOf = (name: string): string => {
  const dot = name.lastIndexOf(".");
  return dot > 0 && dot < name.length - 1 ? name.slice(dot + 1).toLowerCase() : "";
};

/** What kind of text a file's text is, from its media type and name. Extracted text of a PDF or a Word file is `text`. */
export function textKind(mime: string, name: string): TextKind {
  const m = (mime ?? "").split(";")[0].trim().toLowerCase();
  const ext = extensionOf(name);
  if (m === "text/markdown" || m === "text/x-markdown" || ext === "md" || ext === "markdown" || ext === "mdown") return "markdown";
  if (m === "text/csv" || m === "text/tab-separated-values" || ext === "csv" || ext === "tsv") return "csv";
  if (
    m === "application/json" || m === "application/xml" || m === "text/xml" || m === "text/html" || m === "text/css" ||
    m === "application/javascript" || m === "text/javascript" || m === "application/x-yaml" || m === "application/yaml" ||
    m.startsWith("text/x-") || CODE_LANGUAGES[ext] !== undefined
  ) {
    return "code";
  }
  return "text";
}

/** The language a code block is highlighted in, from the file's name; undefined when there is none to name. */
export function codeLanguage(name: string): string | undefined {
  return CODE_LANGUAGES[extensionOf(name)];
}

// --- A small CSV -----------------------------------------------------------------------------------------

/** The largest CSV shown as a table: more rows, columns or characters than this is shown as text. */
export const CSV_LIMITS = { rows: 200, columns: 12, chars: 60000 };

/** Reads CSV (RFC 4180: quotes, doubled quotes, line breaks inside quotes). Returns null when it is not small enough. */
export function parseCsv(text: string, delimiter: string): string[][] | null {
  if (text.length > CSV_LIMITS.chars) return null;
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (quoted) {
      if (ch === '"') {
        if (text[i + 1] === '"') {
          cell += '"';
          i += 1;
        } else quoted = false;
      } else cell += ch;
    } else if (ch === '"' && cell === "") quoted = true;
    else if (ch === delimiter) {
      row.push(cell);
      cell = "";
    } else if (ch === "\n" || ch === "\r") {
      if (ch === "\r" && text[i + 1] === "\n") i += 1;
      row.push(cell);
      cell = "";
      rows.push(row);
      row = [];
      if (rows.length > CSV_LIMITS.rows + 1) return null;
    } else cell += ch;
  }
  if (cell !== "" || row.length > 0) {
    row.push(cell);
    rows.push(row);
  }
  while (rows.length > 0 && rows[rows.length - 1].every((c) => c === "")) rows.pop();
  if (rows.length === 0 || rows.length > CSV_LIMITS.rows + 1) return null;
  const width = Math.max(...rows.map((r) => r.length));
  if (width > CSV_LIMITS.columns) return null;
  return rows.map((r) => (r.length < width ? [...r, ...Array(width - r.length).fill("")] : r));
}

// --- Plain text --------------------------------------------------------------------------------------------

/** Plain text as paragraphs: runs of lines split at blank lines. A single line break stays one, inside its paragraph. */
export function plainParagraphs(text: string): string[] {
  return text
    .replace(/\r\n?/g, "\n")
    .split(/\n[ \t]*\n+/)
    .map((p) => p.replace(/^\n+|\n+$/g, ""))
    .filter((p) => p.trim() !== "");
}

/** How many kilobytes, for the page's own words ("Showing 40 of 1,024 KB"). */
export function kb(chars: number): string {
  const n = Math.max(1, Math.round(chars / 1024));
  return String(n).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}
