import { effect, Scroll, signal, Text, View } from "nsh";
import { Button as BaseButton, RichEditor, StarterKit, TableKit, chain, command, createRichEditor, defineExtension, deleteRange, redo, suggestion, undo } from "nsh/base";
import type { RichCommand, RichEditorSession } from "nsh/base";
import { touchMin } from "../state/shell";
import { FOCUS } from "./Button";
import { TC } from "./motion";

// Block-style editing (spec 0198): nsh's `RichEditor`, the editor of the gallery's Block editor, with the Markdown the
// app stores as the document's form. Type `/` for the menu of blocks, or use the toolbar; `#`, `-`, `1.`, `>` and `**`
// work as they do in Markdown. The text goes in as Markdown and comes out as Markdown (`getMarkdown`), and `onChange`
// is called only when the document changed (an edit, never a focus or a caret move), so a text nobody edited is saved
// exactly as it was loaded. The toolbar is the app's: 44-point targets on a touch screen, one row that scrolls sideways.
// Pasted HTML is read by the editor's schema, which has no script, style or event attribute; links keep `javascript:`
// and `data:` out.

type Block = { id: string; title: string; hint: string; keywords: string; short: string; apply: RichCommand };

const BLOCKS: Block[] = [
  { id: "text", title: "Text", short: "Text", hint: "Plain text", keywords: "paragraph plain", apply: command("setParagraph") },
  { id: "h1", title: "Heading 1", short: "H1", hint: "A big heading", keywords: "title header", apply: command("toggleHeading", { level: 1 }) },
  { id: "h2", title: "Heading 2", short: "H2", hint: "A medium heading", keywords: "subtitle header", apply: command("toggleHeading", { level: 2 }) },
  { id: "h3", title: "Heading 3", short: "H3", hint: "A small heading", keywords: "header", apply: command("toggleHeading", { level: 3 }) },
  { id: "bullet", title: "Bulleted list", short: "•", hint: "A list of points", keywords: "ul unordered bullets", apply: command("toggleBulletList") },
  { id: "numbered", title: "Numbered list", short: "1.", hint: "A list that counts", keywords: "ol ordered steps", apply: command("toggleOrderedList") },
  { id: "todo", title: "To-do list", short: "☐", hint: "Tasks with checkboxes", keywords: "task checkbox", apply: command("toggleTaskList") },
  { id: "quote", title: "Quote", short: "❝", hint: "Set a thought apart", keywords: "blockquote citation", apply: command("toggleBlockquote") },
  { id: "code", title: "Code block", short: "</>", hint: "Code in its own font", keywords: "snippet pre", apply: command("toggleCodeBlock") },
  { id: "divider", title: "Divider", short: "—", hint: "A line between sections", keywords: "rule hr separator", apply: command("setHorizontalRule") },
  { id: "table", title: "Table", short: "▦", hint: "Rows and columns", keywords: "grid", apply: command("insertTable", { rows: 3, cols: 3, withHeaderRow: true }) },
];

const BAR_BLOCKS = ["h1", "h2", "bullet", "numbered", "todo", "quote", "code", "table"];
const MARKS: { title: string; short: string; toggle: string; name: string; style: string }[] = [
  { title: "Bold", short: "B", toggle: "toggleBold", name: "bold", style: "font-bold" },
  { title: "Italic", short: "I", toggle: "toggleItalic", name: "italic", style: "italic" },
  { title: "Strikethrough", short: "S", toggle: "toggleStrike", name: "strike", style: "line-through" },
  { title: "Inline code", short: "<>", toggle: "toggleCode", name: "code", style: "font-mono" },
];

/** `/` opens the menu of blocks: the editor's suggestion plugin, ranked above the keymap so Enter picks before it splits a line. */
const slash = defineExtension({
  name: "slashCommand",
  priority: 1000,
  addProseMirrorPlugins: () => [suggestion({ key: "slash", char: "/", captureKeys: ["ArrowUp", "ArrowDown", "Enter", "Tab"], decorationClass: "text-text-2" })],
});

const EDITOR_CLASSES = {
  content: "gap-2 px-3 py-2",
  placeholder: "text-text-2",
  listMarker: "text-text-2",
  taskCheckbox: "size-4 mr-2 mt-1 rounded border border-border checked:bg-accent-fill checked:border-accent-fill",
  taskCheckmark: "text-on-accent",
  nodes: {
    paragraph: "text-(length:--fs-compose) leading-(--lh-compose) text-text",
    "heading[level=1]": "text-(length:--fs-h2) leading-(--lh-h2) font-semibold text-text",
    "heading[level=2]": "text-(length:--fs-prose) leading-(--lh-prose) font-semibold text-text",
    "heading[level=3]": "text-(length:--fs-compose) leading-(--lh-compose) font-semibold text-text",
    blockquote: "border-l-2 border-text-2/40 pl-3 text-text-2",
    codeBlock: "font-mono text-(length:--fs-ui) leading-(--lh-ui) bg-surface-2 rounded-(--radius-control) px-3 py-2 text-text",
    bulletList: "gap-1 pl-6",
    orderedList: "gap-1 pl-6",
    taskList: "gap-1",
    horizontalRule: "h-px bg-border my-3",
    tableHeader: "font-semibold",
  },
  marks: {
    bold: "font-bold",
    italic: "italic",
    code: "font-mono bg-surface-2 rounded",
    link: "text-accent underline",
    strike: "line-through",
  },
};

/** The size of the writing box: the least height it keeps, in lines of text. */
export type EditorSize = "compact" | "normal" | "tall";
const MIN_HEIGHT: Record<EditorSize, number> = { compact: 72, normal: 120, tall: 240 };

function Key(props: { label: string; short: string; style?: string; pressed?: boolean; disabled?: boolean; onPress: () => void }) {
  return (
    <BaseButton
      onPress={props.onPress}
      disabled={props.disabled}
      accessibilityLabel={props.label}
      selected={props.pressed}
      style={{ minWidth: touchMin(36), minHeight: touchMin(36) }}
      class={`items-center justify-center rounded-(--radius-control) px-2 ${TC()} hover:bg-surface-2 active:bg-surface-2 ${FOCUS} ${props.pressed ? "bg-accent-soft" : ""} ${props.disabled ? "opacity-40" : ""}`}
    >
      <Text class={`text-(length:--fs-ui) leading-(--lh-ui) ${props.pressed ? "text-accent" : "text-text-2"} ${props.style ?? ""}`}>{props.short}</Text>
    </BaseButton>
  );
}

/** The editor: Markdown in, Markdown out. `value` is read when it mounts and again whenever it differs from what the editor last said. */
export function BlockEditor(props: {
  label: string;
  value: string;
  onChange: (markdown: string) => void;
  placeholder?: string;
  size?: EditorSize;
  autoFocus?: boolean;
}) {
  const editor: RichEditorSession = createRichEditor({ extensions: [StarterKit, TableKit, slash], content: props.value, format: "markdown" });
  let last = props.value;
  const revision = signal(editor.revision);
  const open = signal(false);
  const query = signal("");
  const index = signal(0);
  let seen = 0;

  effect(() => {
    const v = props.value;
    if (v !== last) {
      last = v;
      editor.setContent(v, "markdown");
    }
  });
  editor.on("update", () => {
    // The serializer ends a document with a line break; the stored text has none of its own.
    const md = editor.getMarkdown().replace(/\s+$/, "");
    if (md !== last) {
      last = md;
      props.onChange(md);
    }
  });

  const items = () => {
    const q = query().trim().toLowerCase();
    return q ? BLOCKS.filter((b) => `${b.title} ${b.keywords}`.toLowerCase().includes(q)) : BLOCKS;
  };
  const pick = (block: Block) => {
    const range = editor.suggestion("slash")?.range;
    if (range) editor.run(chain([deleteRange({ from: range.from, to: range.to }), block.apply]));
    else editor.run(block.apply);
    editor.focus();
  };
  editor.on("revision", () => {
    revision.set(editor.revision);
    const state = editor.suggestion("slash");
    if (state?.active) {
      if (!open()) {
        open.set(true);
        index.set(0);
      }
      const q = state.query ?? "";
      if (q !== query()) {
        query.set(q);
        index.set(0);
      }
      if (state.keyCount > seen) {
        seen = state.keyCount;
        const n = items().length;
        if (state.lastKey === "ArrowDown" && n) index.set((index() + 1) % n);
        else if (state.lastKey === "ArrowUp" && n) index.set((index() + n - 1) % n);
        else if (n && (state.lastKey === "Enter" || state.lastKey === "Tab")) pick(items()[Math.min(index(), n - 1)]);
      }
    } else if (open()) {
      open.set(false);
      query.set("");
      seen = 0;
    }
  });
  if (props.autoFocus) setTimeout(() => editor.focus(), 0);

  const run = (cmd: RichCommand) => {
    editor.run(cmd);
    editor.focus();
  };
  const on = (name: string) => {
    void revision();
    return editor.isActive(name);
  };
  const canDo = (cmd: RichCommand) => {
    void revision();
    return editor.can(cmd);
  };
  const barBlock = (id: string) => BLOCKS.find((b) => b.id === id)!;

  const menu = () => (
    <View role="listbox" accessibilityLabel="Blocks" class="w-64 max-w-full rounded-(--radius-control) border border-glass-border bg-glass-solid p-1.5 shadow-float dark:shadow-float-dark">
      <If when={items().length > 0} else={<Text class="px-3 py-2 text-(length:--fs-ui) leading-(--lh-ui) text-text-2">No block matches.</Text>}>
        <Scroll class="max-h-64">
        <Each of={items()} key={(b) => b.id}>
          {(b, i) => (
            <BaseButton
              onPress={() => pick(b())}
              role="option"
              accessibilityLabel={b().title}
              style={{ minHeight: touchMin(36) }}
              class={`flex-row items-center gap-3 rounded-(--radius-control) px-3 py-1.5 ${index() === i() ? "bg-accent-soft" : "hover:bg-surface-2"}`}
            >
              <Text class="w-8 text-center text-(length:--fs-ui) leading-(--lh-ui) font-medium text-text-2">{b().short}</Text>
              <View class="min-w-0 flex-1">
                <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text">{b().title}</Text>
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">{b().hint}</Text>
              </View>
            </BaseButton>
          )}
        </Each>
        </Scroll>
      </If>
    </View>
  );

  const bar = (
    <Scroll horizontal scrollbar={false} class="flex-none" accessibilityLabel="Formatting">
      <View role="toolbar" accessibilityLabel="Formatting" class="flex-row items-center gap-0.5 px-1.5 py-1">
        <Key label="Undo" short="↶" disabled={!canDo(undo())} onPress={() => run(undo())} />
        <Key label="Redo" short="↷" disabled={!canDo(redo())} onPress={() => run(redo())} />
        <View class="mx-1 h-5 w-px bg-border" />
        <Each of={MARKS}>
          {(m) => <Key label={m().title} short={m().short} style={m().style} pressed={on(m().name)} onPress={() => run(command(m().toggle))} />}
        </Each>
        <View class="mx-1 h-5 w-px bg-border" />
        <Each of={BAR_BLOCKS}>
          {(id) => <Key label={barBlock(id()).title} short={barBlock(id()).short} onPress={() => run(barBlock(id()).apply)} />}
        </Each>
      </View>
    </Scroll>
  );

  return (
    <View class="min-w-0 overflow-hidden rounded-(--radius-control) border border-control bg-surface focus-within:border-accent">
      <RichEditor
        editor={editor}
        accessibilityLabel={props.label}
        placeholder={props.placeholder}
        classes={EDITOR_CLASSES}
        style={{ minHeight: MIN_HEIGHT[props.size ?? "normal"], maxHeight: 360 }}
        bubbleMenu={open() ? menu() : undefined}
        bubbleMenuPlacement="bottom"
        inputAccessoryViewID={undefined}
      />
      <View class="border-t border-border">{bar}</View>
    </View>
  );
}
