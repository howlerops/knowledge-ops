import { Clipboard, openUrl, signal, Text, View } from "nsh";
import type { JSX } from "nsh";
import { TextView } from "nsh/base";
import type { MarkdownExtension, TextViewCustomNode, TextViewDocument, TextViewInline } from "nsh/base";
import { Button, TextButton } from "./Button";
import { Icon } from "./Icon";
import { parseCsv, plainParagraphs, safeLink } from "./prose";
import type { SafeLink } from "./prose";

// One component shows every text that may be Markdown (spec 0198): an answer, a memory, a file's text, a claim, a ledger
// entry, an ontology description. nsh's `TextView` reads the Markdown in Rust and draws it with the app's own text and
// views; this wraps it with what the app needs of it:
//
//  - Never raw HTML: `options.html` is off, so a tag in the text is shown as the characters it is, never read as markup.
//  - Never remote content: `options.images` is off, so `![alt](https://…)` shows its alt text and nothing is fetched.
//  - Links open only after a person says so, and only the four safe schemes (`safeLink`): a press on one shows where it
//    goes, with Open, Copy link and Cancel. Anything else (a script, a path, an anchor) does nothing.
//  - The app's own sizes and colours: every colour is a token (so a person's own palette and dark mode apply).
//  - `[2]` and `[A1]` in an answer are the app's citation chips: the `cite` pattern extension turns them into nodes
//    and `renderCite` draws them, so they keep working inside rendered text.

export type ProseSize = "prose" | "ui" | "meta";

const SIZE: Record<ProseSize, { root: string; code: string; h1: string; h2: string; h3: string }> = {
  prose: {
    root: "text-(length:--fs-prose) leading-(--lh-prose)",
    code: "text-(length:--fs-ui) leading-(--lh-ui)",
    h1: "text-(length:--fs-h2) leading-(--lh-h2)",
    h2: "text-(length:--fs-prose) leading-(--lh-prose)",
    h3: "text-(length:--fs-prose) leading-(--lh-prose)",
  },
  ui: {
    root: "text-(length:--fs-ui) leading-(--lh-ui)",
    code: "text-(length:--fs-meta) leading-(--lh-meta)",
    h1: "text-(length:--fs-prose) leading-(--lh-prose)",
    h2: "text-(length:--fs-ui) leading-(--lh-ui)",
    h3: "text-(length:--fs-ui) leading-(--lh-ui)",
  },
  meta: {
    root: "text-(length:--fs-meta) leading-(--lh-meta)",
    code: "text-(length:--fs-meta) leading-(--lh-meta)",
    h1: "text-(length:--fs-ui) leading-(--lh-ui)",
    h2: "text-(length:--fs-meta) leading-(--lh-meta)",
    h3: "text-(length:--fs-meta) leading-(--lh-meta)",
  },
};

const CITE: MarkdownExtension[] = [{ name: "cite", pattern: "\\[(A?\\d+)\\]" }];

/** The parts of a `TextView`, in the app's tokens. */
function parts(size: ProseSize, tone: "text" | "text-2") {
  const s = SIZE[size];
  return {
    root: `min-w-0 ${s.root} ${tone === "text" ? "text-text" : "text-text-2"}`,
    heading: "font-semibold tracking-heading text-text",
    heading1: s.h1,
    heading2: s.h2,
    heading3: s.h3,
    heading4: s.h3,
    heading5: s.h3,
    heading6: s.h3,
    link: "text-accent",
    strong: "font-semibold",
    code: `font-mono ${s.code} rounded bg-surface-2 text-text`,
    keyboard: `font-mono ${s.code} rounded bg-surface-2 text-text`,
    blockquote: "border-l-2 border-text-2/40 pl-3 text-text-2",
    codeBlock: "rounded-(--radius-control) border border-border bg-surface-2",
    codeBlockCode: `font-mono ${s.code} text-text`,
    listMarker: "text-text-2",
    taskMarker: "border-border",
    rule: "border-border",
    table: "text-text",
    tableGrid: "border-border",
    tableRow: "border-border",
    tableHead: "bg-surface-2",
    tableCell: `${s.code} text-text border-border`,
    tableHeaderCell: `${s.code} font-semibold text-text-2 border-border`,
    footnote: "text-text-2",
    footnoteLabel: "text-text-2",
    summary: "font-medium text-text",
  };
}

/**
 * Markdown, drawn. `text` is the source. `cite` draws `[n]` and `[A1]` as the app's chips (given the marker without brackets);
 * without it they stay text. `plain` draws the text as paragraphs and reads no Markdown (a short note a person typed).
 */
export function Markdown(props: {
  text: string;
  size?: ProseSize;
  tone?: "text" | "text-2";
  cite?: (marker: string) => JSX.Element;
  /** The text can be selected and copied (a long press on a phone). On for reading, off for a row that is itself pressable. */
  selectable?: boolean;
}) {
  const size = () => props.size ?? "prose";
  const pending = signal<SafeLink | null>(null);
  const press = (url: string) => {
    const link = safeLink(url);
    // Anything but a safe link does nothing at all: the text is stored data, never an instruction.
    pending.set(link);
  };
  const custom = (node: TextViewCustomNode): JSX.Element => {
    const marker = node.attributes?.["1"] ?? node.text ?? "";
    return props.cite ? props.cite(marker) : (<Text>{node.text ?? ""}</Text>);
  };
  return (
    <View class="min-w-0 gap-2">
      <TextView
        markdown={props.text}
        options={{ html: false, images: false, math: false, frontmatter: false }}
        extensions={props.cite ? CITE : []}
        renderCustom={custom}
        selectable={props.selectable ?? true}
        links="report"
        contextMenu={[{ id: "copy" }]}
        codeBlockActions={[{ id: "copy", label: "Copy code" }]}
        codeBlockScrollbar={false}
        tableScrollbar={false}
        onLinkPress={({ url }) => press(url)}
        classes={parts(size(), props.tone ?? "text")}
        class="min-w-0"
      />
      <LinkAsk link={pending()} onClose={() => pending.set(null)} />
    </View>
  );
}

/** What a press on a link shows before anything opens: where it goes, and three choices. */
function LinkAsk(props: { link: SafeLink | null; onClose: () => void }) {
  const copied = signal(false);
  return (
    <If when={props.link}>
      {(link) => (
        <View
          role="group"
          accessibilityLabel="Open this link?"
          class="gap-2 rounded-(--radius-control) border border-border bg-surface-2 p-3"
        >
          <View class="flex-row items-start gap-2">
            <View class="pt-0.5">
              <Icon name="share" tone="text-2" />
            </View>
            <View class="min-w-0 flex-1 gap-0.5">
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">
                {link().kind === "web" ? "This link leaves the app and opens in a new tab:" : link().kind === "mail" ? "This writes an email to:" : "This calls:"}
              </Text>
              <Text class="text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text">{link().where}</Text>
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2" style={{ numberOfLines: 2 }}>
                {link().href}
              </Text>
            </View>
          </View>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button
              label="Open"
              small
              accessibilityLabel={`Open ${link().where}`}
              onPress={() => {
                void openUrl(link().href).catch(() => undefined);
                props.onClose();
              }}
            />
            <TextButton
              label={copied() ? "Copied" : "Copy link"}
              accessibilityLabel="Copy link"
              onPress={() => {
                void Clipboard.writeText(link().href);
                copied.set(true);
                setTimeout(() => copied.set(false), 1500);
              }}
            />
            <TextButton label="Cancel" accessibilityLabel="Cancel opening the link" onPress={props.onClose} />
          </View>
        </View>
      )}
    </If>
  );
}

// --- The other views of a file's text --------------------------------------------------------------------

/** Plain text: paragraphs in the app's reading type, no Markdown read. A single line break stays one. */
export function PlainText(props: { text: string; size?: ProseSize }) {
  const size = () => SIZE[props.size ?? "ui"];
  return (
    <View class="min-w-0 gap-3">
      <Each of={plainParagraphs(props.text)}>
        {(p) => <Text class={`${size().root} text-text`}>{p()}</Text>}
      </Each>
    </View>
  );
}

/** The text exactly as stored, in the monospace face, wrapping at the box. */
export function RawText(props: { text: string }) {
  return (
    <View class="min-w-0">
      <Text class="font-mono text-(length:--fs-meta) leading-(--lh-meta) text-text">{props.text}</Text>
    </View>
  );
}

const textOf = (s: string): TextViewInline[] => [{ type: "text", text: s }];

/** Code with its language's colours, scrolling sideways, built as a document so nothing in it is read as Markdown. */
export function CodeText(props: { code: string; language?: string }) {
  const doc = (): TextViewDocument => ({ blocks: [{ type: "codeBlock", code: props.code, language: props.language }] });
  return (
    <TextView
      document={doc()}
      selectable
      codeBlockActions={[{ id: "copy", label: "Copy code" }]}
      codeBlockScrollbar={false}
      classes={parts("ui", "text")}
      class="min-w-0"
    />
  );
}

/** A small CSV as a table (its first row the header). Null when it is too big or not rectangular enough: the caller shows text. */
export function csvTable(text: string, delimiter: string): TextViewDocument | null {
  const rows = parseCsv(text, delimiter);
  if (rows === null || rows.length === 0) return null;
  const [head, ...body] = rows;
  return {
    blocks: [
      {
        type: "table",
        head: head.map((c) => ({ content: textOf(c) })),
        rows: body.map((r) => r.map((c) => ({ content: textOf(c) }))),
      },
    ],
  };
}

export function CsvTable(props: { doc: TextViewDocument }) {
  return (
    <TextView
      document={props.doc}
      selectable
      tableScrollbar={false}
      classes={parts("ui", "text")}
      class="min-w-0"
    />
  );
}
