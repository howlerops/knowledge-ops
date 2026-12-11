import { Clipboard, signal, Text, View } from "nsh";
import { IconButton, TextButton } from "./Button";
import { CodeText, CsvTable, csvTable, Markdown, PlainText, RawText } from "./Markdown";
import { codeLanguage, cutText, kb, lineCount, textKind } from "./prose";
import type { TextKind } from "./prose";
import { Segmented } from "./Tabs";

// The text read from a file, shown for what the file is (spec 0198): Markdown formatted, a small CSV as a table, code
// with its colours, anything else (a PDF's or a Word file's text) as paragraphs. A toggle shows the text as it is stored,
// and Copy takes the whole of it. A long text is shown in pages: the start first, then more on request, so a file of a
// megabyte opens as fast as a short one and a phone never lays out more than a person asked to read.

/** What shows before "Show all": the first 40 lines (the first 6,000 characters at most, cut where a block ends). */
export const PREVIEW_LINES = 40;
const PREVIEW_CHARS = 6000;
/** What "Show all" shows first, and what each "Show more" adds. */
export const FIRST_PAGE_CHARS = 24000;
export const NEXT_PAGE_CHARS = 40000;

const FORMATTED_LABEL: Record<TextKind, string> = { markdown: "Formatted", csv: "Table", code: "Highlighted", text: "Text" };

export function DocumentText(props: { text: string; mime: string; name: string }) {
  const kind = (): TextKind => textKind(props.mime, props.name);
  const view = signal<"formatted" | "raw">("formatted");
  const open = signal(false);
  const more = signal(0);
  const copied = signal(false);

  const lines = () => lineCount(props.text);
  const preview = () => cutText(props.text, PREVIEW_LINES, PREVIEW_CHARS);
  const limit = () => FIRST_PAGE_CHARS + more() * NEXT_PAGE_CHARS;
  const shown = (): string => (open() ? cutText(props.text, Number.MAX_SAFE_INTEGER, limit()) : preview());
  const long = () => preview().length < props.text.length;
  const rest = () => props.text.length - shown().length;

  const table = () => (kind() === "csv" && view() === "formatted" ? csvTable(props.text, /\.tsv$/i.test(props.name) || /tab-separated/i.test(props.mime) ? "\t" : ",") : null);

  return (
    <View class="gap-2">
      <View class="flex-row flex-wrap items-center gap-2">
        <Segmented
          label="How to show the text"
          items={[
            { id: "formatted", label: FORMATTED_LABEL[kind()] },
            { id: "raw", label: "Raw" },
          ]}
          value={view()}
          onChange={(v) => view.set(v === "raw" ? "raw" : "formatted")}
        />
        <View class="flex-1" />
        <IconButton
          icon={copied() ? "check" : "copy"}
          label="Copy the text"
          tone={copied() ? "ok" : "text-2"}
          onPress={() => {
            void Clipboard.writeText(props.text);
            copied.set(true);
            setTimeout(() => copied.set(false), 1500);
          }}
        />
      </View>
      <View class="min-w-0 gap-2 rounded-(--radius-control) border border-border bg-surface p-3" role="group" accessibilityLabel="Extracted text">
        <If
          when={table()}
          else={
            <If
              when={view() === "raw" || (kind() === "csv" && view() === "formatted")}
              else={
                <If
                  when={kind() === "markdown"}
                  else={
                    <If when={kind() === "code"} else={<PlainText text={shown()} />}>
                      <CodeText code={shown()} language={codeLanguage(props.name)} />
                    </If>
                  }
                >
                  <Markdown text={shown()} size="ui" />
                </If>
              }
            >
              <If when={kind() === "csv" && view() === "formatted"}>
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">This table is too big to draw here. Here is the text as it is stored.</Text>
              </If>
              <RawText text={shown()} />
            </If>
          }
        >
          {(doc) => <CsvTable doc={doc()} />}
        </If>
      </View>
      <If when={!table() && long()}>
        <View class="flex-row flex-wrap items-center gap-2">
          <If
            when={open()}
            else={<TextButton label={`Show all ${lines()} lines`} onPress={() => open.set(true)} icon="chevron-down" />}
          >
            <If when={rest() > 0}>
              <TextButton
                label={`Show more (${kb(shown().length)} of ${kb(props.text.length)} KB)`}
                accessibilityLabel="Show more of the text"
                onPress={() => more.update((n) => n + 1)}
                icon="chevron-down"
              />
            </If>
            <TextButton
              label="Show less"
              onPress={() => {
                open.set(false);
                more.set(0);
              }}
              icon="chevron-up"
            />
          </If>
        </View>
      </If>
    </View>
  );
}
