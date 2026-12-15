// Dev access (specs 0097, 0100, 0220 to 0223; ADR 0015 layer 3): a person describes a change to the app, the server's
// assistant may ask a question or two and writes a plan, the person approves it, a coding agent builds it, and the
// person tries the result on their own session, asks for changes, and hands it to an engineer when it looks good.
//
// Everything here is behind `me.dev_access` (a shaper or an engineer) or `me.dev_operator` (who edits the list of
// people). Without either nothing in this file calls the server (the routes are 404 for such a person on purpose).
// Words shown to the person are plain: the contract's table (0220 C2) for statuses, the server's own sentences for
// reasons, and never a branch name or "CI".

import { batch, colorScheme, signal, windowSize } from "nsh";
import { api, ApiError, describeError } from "../api";
import type {
  DevAccessChange,
  DevAccessList,
  DevBudget,
  DevEvent,
  DevEventKind,
  DevFiled,
  DevKind,
  DevNotification,
  DevNotificationKind,
  DevPlanInput,
  DevPointed,
  DevRequest,
  DevRole,
} from "../api";
import { onResume } from "./net";
import { location, pathFor } from "./router";
import { me } from "./session";

// --- Who --------------------------------------------------------------------------------------------------------

/** The dev button shows for a shaper, an engineer, or an operator (0220 C6). */
export const hasDevAccess = (): boolean => me()?.dev_access === true || me()?.dev_operator === true;
/** May file and see requests. */
export const canRequest = (): boolean => me()?.dev_access === true;
export const isOperator = (): boolean => me()?.dev_operator === true;
/** The person's role. An older server sends no role: everyone with dev access was an engineer (0220 C1). */
export const devRole = (): DevRole | null => {
  const m = me();
  if (!m || m.dev_access !== true) return null;
  return m.dev_role ?? "engineer";
};
export const isEngineer = (): boolean => devRole() === "engineer";

// --- The panel --------------------------------------------------------------------------------------------------

export const devOpen = signal(false);
export const panelTab = signal<"requests" | "people">("requests");
/** The tab shown: an operator without a role has only People. */
export const shownTab = (): "requests" | "people" => (!canRequest() ? "people" : isOperator() ? panelTab() : "requests");

export const requests = signal<DevRequest[]>([]);
export const budget = signal<DevBudget | null>(null);
export const requestsStatus = signal<"idle" | "loading" | "ready" | "error">("idle");
export const requestsError = signal<string | null>(null);
/** An engineer reads everyone's requests too (0222 rule 22). */
export const scope = signal<"mine" | "all">("mine");
/** Each request's history, once read (`events` comes only with one request). */
export const histories = signal<Record<string, DevEvent[]>>({});

// --- The form ---------------------------------------------------------------------------------------------------

/** The starting point chosen; null shows the four (0221 rule 7). */
export const kind = signal<DevKind | null>(null);
export const title = signal("");
export const description = signal("");
export const pointed = signal<DevPointed | null>(null);
export const filing = signal(false);
export const fileError = signal<string | null>(null);
export const filed = signal<string | null>(null);

export const canaryBusy = signal<string | null>(null);
export const canaryError = signal<string | null>(null);
/** The switch was made but this window could not reload itself: say so. */
export const reloadNeeded = signal(false);

/** The page's route as the server should see it: the address the person is looking at. */
export const currentRoute = (): string => pathFor(location());

/** The canary build this session runs, or null. */
export const activeCanary = (): string | null => me()?.canary ?? null;

export interface Template {
  kind: DevKind;
  label: string;
  line: string;
  placeholder: string;
  example: string;
}

/** The four starting points (0221 rule 7). */
export const TEMPLATES: Template[] = [
  {
    kind: "words",
    label: "Change words",
    line: "A label, a message or a title should say something else.",
    placeholder: "Where is it, what does it say now, and what should it say?",
    example: "On the Vault page the button says Upload files. It should say Add files.",
  },
  {
    kind: "looks",
    label: "Change how something looks",
    line: "Colours, sizes or where something sits.",
    placeholder: "What looks wrong, and how should it look?",
    example: "In dark mode the Save button in the document editor is hard to see. Make it stand out like the other main buttons.",
  },
  {
    kind: "broken",
    label: "Something is broken",
    line: "Something does not work the way it should.",
    placeholder: "What did you do, what happened, and what did you expect?",
    example: "On a phone I open a document and tap Share. Nothing happens. I expected the share options to open.",
  },
  {
    kind: "idea",
    label: "New idea",
    line: "Something the app does not do yet.",
    placeholder: "What would you like, and who is it for?",
    example: "On the Ask page, show my three latest questions under the box so I can ask one again with a tap.",
  },
];
export const template = (): Template | null => TEMPLATES.find((t) => t.kind === kind()) ?? null;

/**
 * What a request carries, said before it is sent. The app cannot take a screenshot of itself (nsh has no capture
 * call; a browser's own tab capture is outside what this app may call), so none is ever offered or sent.
 */
export const CARRIES = "Your title, your words and the page address.";
export const CARRIES_POINTED = "Your title, your words, the page address, and the part you pointed at: its name, the window size and the theme.";
export const NO_SCREENSHOT =
  "No screenshot is attached. This app cannot capture its own window, so nothing from the screen is sent: only the text you write and the page address.";

// --- Plain words (0220 C2, C8) ----------------------------------------------------------------------------------

export type Tone = "neutral" | "accent" | "warn";

/** The chip of a request: the contract's words, never the status code. */
export function statusWords(r: DevRequest): { label: string; tone: Tone } {
  switch (r.status) {
    case "shaping": {
      const s = r.shape?.state;
      if (s === "questions") return { label: "Needs your answer", tone: "accent" };
      if (s === "failed") return { label: "Could not check it", tone: "warn" };
      return { label: "Checking your request", tone: "neutral" };
    }
    case "planned":
      return { label: "Plan ready for you", tone: "accent" };
    case "queued":
      if (r.waiting === "slot") return { label: "Waiting its turn", tone: "neutral" };
      if (r.waiting === "not_configured") return { label: "Saved, not started", tone: "neutral" };
      return { label: "Starting soon", tone: "neutral" };
    case "dispatched":
      return { label: "Building", tone: "accent" };
    case "opened":
      return r.handoff === "asked" ? { label: "Handing to an engineer", tone: "accent" } : { label: "Ready to try", tone: "accent" };
    case "check_failed":
      return { label: "Built with problems", tone: "warn" };
    case "refused":
      return { label: "Not built", tone: "warn" };
    case "failed":
      return { label: "Something went wrong", tone: "warn" };
    case "cancelled":
      return { label: "Cancelled", tone: "neutral" };
    case "in_review":
      return { label: "With an engineer", tone: "accent" };
    case "merged":
      return { label: "Shipped", tone: "accent" };
    case "closed":
      return { label: "Not shipped", tone: "neutral" };
    default:
      return { label: "Updated", tone: "neutral" };
  }
}

export const STEPS = ["Planned", "Building", "Ready to try", "With an engineer", "Shipped"] as const;
export type StepState = "done" | "current" | "problem" | "todo";

/** The five-step timeline from the status alone (0220 C2); null for a cancelled request (or an unknown status). */
export function timeline(status: string): StepState[] | null {
  const at = (current: number, problem = false): StepState[] =>
    STEPS.map((_, i) => (i < current ? "done" : i === current ? (problem ? "problem" : "current") : "todo"));
  switch (status) {
    case "shaping":
    case "planned":
      return at(0);
    case "queued":
    case "dispatched":
      return at(1);
    case "opened":
      return at(2);
    case "check_failed":
      return at(2, true);
    case "refused":
    case "failed":
      return at(1, true);
    case "in_review":
      return at(3);
    case "merged":
      return STEPS.map(() => "done");
    case "closed":
      return at(3, true);
    default:
      return null;
  }
}

export const STEP_WORDS: Record<StepState, string> = { done: "done", current: "current", problem: "has a problem", todo: "not yet" };

const EVENT_WORDS: Record<DevEventKind, string> = {
  filed: "Request sent",
  questions_asked: "The assistant asked some questions",
  answered: "Questions answered",
  plan_ready: "Plan ready",
  plan_edited: "Plan changed",
  approved: "Approved to build",
  lane_widened: "Allowed changes beyond the app's screens",
  lane_narrowed: "Kept to the app's screens",
  build_started: "Building started",
  built: "Ready to try",
  built_with_problems: "Built with problems",
  not_built: "Not built",
  failed: "Something went wrong",
  preview_ready: "Pictures ready",
  change_asked: "A change was asked for",
  looks_good: "Said it looks good",
  ready_for_review: "Handed to an engineer",
  shipped: "Shipped",
  not_shipped: "Not shipped",
  cancelled: "Cancelled",
};

/** One line of "What happened". */
export function eventWords(e: DevEvent, mine: boolean): string {
  if (e.kind === "change_asked") return `${mine ? "You asked for a change" : "A change was asked for"}${e.text ? `: "${e.text}"` : ""}`;
  if (e.kind === "filed" && mine) return "You sent the request";
  if (e.kind === "looks_good" && mine) return "You said it looks good";
  return EVENT_WORDS[e.kind] ?? "Updated";
}

export const NOTIFICATION_WORDS: Record<DevNotificationKind, string> = {
  ready_to_try: "Ready to try",
  needs_you: "Needs you",
  shipped: "Shipped",
  not_shipped: "Not shipped",
  ready_for_review: "Ready for review",
};

/** "January 1": day and month in the person's own locale. The month starts in UTC, so it is read in UTC. */
export function dayMonth(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso.slice(0, 10);
  try {
    return d.toLocaleDateString(undefined, { day: "numeric", month: "long", timeZone: "UTC" });
  } catch (_) {
    return iso.slice(0, 10);
  }
}

/** "Dec 5, 10:00 AM" in the person's locale. */
export function when(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso.slice(0, 16).replace("T", " ");
  try {
    return d.toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
  } catch (_) {
    return iso.slice(0, 16).replace("T", " ");
  }
}

/** "Dec 5": the date of a request row. */
export function shortDate(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso.slice(0, 10);
  try {
    return d.toLocaleDateString(undefined, { month: "short", day: "numeric" });
  } catch (_) {
    return iso.slice(0, 10);
  }
}

/** The line under the form (0220 rule 12). */
export function budgetLine(b: DevBudget | null): string | null {
  if (!b) return null;
  if (b.runs_limit <= 0) return "You can describe changes, but builds are turned off for you.";
  return `You have used ${b.runs_used} of your ${b.runs_limit} builds this month. They reset on ${dayMonth(b.resets_at)}.`;
}

/** What a refusal over a monthly cap says (0220 rule 12), or null for any other failure. */
export function budgetRefusal(e: unknown): string | null {
  if (!(e instanceof ApiError) || e.code !== "run_budget_spent") return null;
  const d = (e.details ?? {}) as { scope?: string; resets_at?: string };
  const at = d.resets_at ?? budget()?.resets_at;
  const reset = at ? ` They reset on ${dayMonth(at)}.` : "";
  return d.scope === "everyone" ? `All builds for this month are used up.${reset}` : `You have used all your builds this month.${reset}`;
}

export const SHAPE_LIMIT = "You have checked many requests today. Try again tomorrow.";
export const OUTSIDE_SCREENS = "This needs changes beyond the app's screens. An engineer has to allow that first.";

/** What the panel says after a build was asked for (0220 rule 11), by `dispatch`. */
export function dispatchWords(f: Pick<DevFiled, "dispatch" | "reason" | "status">): string {
  switch (f.dispatch) {
    case "dispatched":
      return "Your request is being built. It shows here when it is ready to try.";
    case "waiting":
      return "Your request is waiting its turn. It starts when the one before it finishes.";
    case "not_configured":
      return "Your request is saved. Building is not set up on this server yet, so nobody is working on it.";
    case "failed":
      return `Your request is saved, but the build could not be started.${f.reason ? ` ${f.reason}` : ""}`;
    case "not_yet":
      return f.status === "planned"
        ? "Your request is saved. Check the plan below, then choose Build it."
        : "Your request is saved. The assistant is reading it now.";
    default:
      return "Your request is saved.";
  }
}

/** The usual refusals of a request's actions, in plain words; anything else as the shared describer says it. */
export function actionError(e: unknown): string {
  const spent = budgetRefusal(e);
  if (spent) return spent;
  if (e instanceof ApiError) {
    if (e.code === "shape_limit") return SHAPE_LIMIT;
    if (e.code === "needs_engineer") return OUTSIDE_SCREENS;
    if (e.code === "wrong_state") return "This request changed meanwhile. It now shows as it is.";
    if (e.code === "not_configured") return "Handing to an engineer is not set up on this server yet.";
    if (e.status === 404) return "This request is not available to you any more.";
  }
  return describeError(e);
}

// --- Loading ----------------------------------------------------------------------------------------------------

/** Puts a request read on its own into the list, keeping its place. */
function merge(r: DevRequest): void {
  const { events, ...row } = r;
  batch(() => {
    requests.set(requests().map((x) => (x.id === row.id ? { ...x, ...row } : x)));
    if (events) histories.set({ ...histories(), [row.id]: events });
  });
  pollSoon();
}

export async function loadRequests(): Promise<void> {
  if (!canRequest()) return;
  requestsStatus.set("loading");
  try {
    const list = await api.devRequestList(isEngineer() ? scope() : "mine");
    batch(() => {
      requests.set(list.requests);
      budget.set(list.budget ?? null);
      requestsError.set(null);
      requestsStatus.set("ready");
    });
    pollSoon();
  } catch (e) {
    batch(() => {
      requestsError.set(describeError(e));
      requestsStatus.set("error");
    });
  }
}

export function setScope(next: "mine" | "all"): void {
  if (scope() === next) return;
  scope.set(next);
  void loadRequests();
}

/** Reads one request with its history ("What happened"). */
export async function loadHistory(id: string): Promise<void> {
  try {
    merge(await api.devRequest(id));
  } catch (e) {
    requestsError.set(describeError(e));
  }
}

// While the assistant reads a request, the panel asks again every 2 seconds until it is done (0221 rule 9), and
// stops when the panel closes.
let pollTimer: ReturnType<typeof setTimeout> | undefined;
const thinking = (): string[] => requests().filter((r) => r.status === "shaping" && r.shape?.state === "thinking").map((r) => r.id);

function pollSoon(): void {
  if (pollTimer !== undefined || !devOpen() || thinking().length === 0) return;
  pollTimer = setTimeout(() => {
    pollTimer = undefined;
    void pollOnce();
  }, 2000);
}

async function pollOnce(): Promise<void> {
  if (!devOpen()) return;
  for (const id of thinking()) {
    try {
      merge(await api.devRequest(id));
    } catch (_) {
      // the next look tries again
    }
  }
  pollSoon();
}

function stopPolling(): void {
  if (pollTimer !== undefined) clearTimeout(pollTimer);
  pollTimer = undefined;
}

// --- New for you (0222 rule 21) ---------------------------------------------------------------------------------

/** The count on the three Dev panel buttons. */
export const devUnread = signal(0);
/** What was new when the panel opened: kept on screen while it stays open. */
export const newItems = signal<DevNotification[]>([]);
/** A request the person jumped to from "New": its card is marked. */
export const highlighted = signal<string | null>(null);

let unreadOf: unknown = null;
/** Follows the count `/v1/me` brings (sign-in, a fresh look at the session). */
export function syncUnread(): void {
  const m = me();
  if (m === unreadOf) return;
  unreadOf = m;
  devUnread.set(m?.dev_access === true ? Math.max(0, m.dev_unread ?? 0) : 0);
}

/** Reads the count again (when the panel closes, and when the tab is shown again). */
export async function refreshUnread(): Promise<void> {
  if (!canRequest()) return;
  try {
    const n = await api.devNotifications();
    devUnread.set(Math.max(0, n.unread));
  } catch (_) {
    // the badge keeps what it had
  }
}

async function loadNew(): Promise<void> {
  try {
    const n = await api.devNotifications();
    newItems.set(n.items.filter((i) => !i.read));
    const after = await api.readDevNotifications({ all: true });
    devUnread.set(Math.max(0, after.unread));
  } catch (_) {
    // the list stays without "New"
  }
}

onResume(() => {
  if (!devOpen()) void refreshUnread();
});

/** Jumps from "New" to its request. */
export function showRequest(id: string): void {
  highlighted.set(id);
}

// --- Opening and closing ------------------------------------------------------------------------------------------

export function openPanel(): void {
  if (!hasDevAccess()) return;
  devOpen.set(true);
  if (canRequest()) {
    newItems.set([]);
    highlighted.set(null);
    void loadRequests();
    void loadNew();
  }
  if (isOperator() && shownTab() === "people") void loadPeople();
}

export function closePanel(): void {
  devOpen.set(false);
  stopPolling();
  void refreshUnread();
}

export function showTab(t: "requests" | "people"): void {
  panelTab.set(t);
  if (t === "people") void loadPeople();
  else void loadRequests();
}

// --- Filing -----------------------------------------------------------------------------------------------------

export function chooseTemplate(k: DevKind): void {
  batch(() => {
    kind.set(k);
    fileError.set(null);
    filed.set(null);
  });
}

/** Back to the four starting points: the words and the pointed part go too. */
export function startOver(): void {
  batch(() => {
    kind.set(null);
    title.set("");
    description.set("");
    pointed.set(null);
    fileError.set(null);
  });
}

/** Files the request with exactly the declared fields: title, words, route, the starting point and what was pointed at. */
export async function fileRequest(): Promise<void> {
  const t = title().trim();
  const d = description().trim();
  if (t === "" || d === "") {
    fileError.set("Give the change a title and say what you want.");
    return;
  }
  filing.set(true);
  batch(() => {
    fileError.set(null);
    filed.set(null);
  });
  try {
    const route = currentRoute();
    const k = kind();
    const p = pointed();
    const r = await api.fileDevRequest({
      title: t,
      description: d,
      ...(route === "" ? {} : { route }),
      ...(k ? { kind: k } : {}),
      ...(p ? { pointed: p } : {}),
    });
    batch(() => {
      title.set("");
      description.set("");
      pointed.set(null);
      kind.set(null);
      filed.set(dispatchWords(r));
    });
    await loadRequests();
  } catch (e) {
    const spent = budgetRefusal(e);
    if (spent) fileError.set(spent);
    else if (e instanceof ApiError && e.code === "rate_limited") {
      const secs = (e.details as { retry_after_seconds?: unknown } | undefined)?.retry_after_seconds;
      const mins = typeof secs === "number" ? Math.max(1, Math.ceil(secs / 60)) : null;
      fileError.set(`You have filed too many requests this hour.${mins ? ` Try again in about ${mins} minute${mins === 1 ? "" : "s"}.` : ""}`);
    } else if (e instanceof ApiError && e.status === 404) {
      fileError.set("Dev access is not available for you any more.");
    } else if (e instanceof ApiError && e.status === 413) {
      fileError.set("The request is too large. Shorten the description.");
    } else {
      fileError.set(describeError(e));
    }
  } finally {
    filing.set(false);
  }
}

// --- Point at it (0221 rule 8) ----------------------------------------------------------------------------------

export const pointing = signal(false);

/** Closes the sheet and waits for the next tap on the app. */
export function startPointing(): void {
  batch(() => {
    devOpen.set(false);
    pointing.set(true);
  });
  stopPolling();
}

/** Escape or Cancel: nothing is recorded and the sheet opens again. */
export function cancelPointing(): void {
  if (!pointing()) return;
  batch(() => {
    pointing.set(false);
    devOpen.set(true);
  });
}

interface DomEl {
  getAttribute(name: string): string | null;
  closest(sel: string): DomEl | null;
  querySelector?(sel: string): DomEl | null;
  contains?(other: DomEl): boolean;
  tagName?: string;
  innerText?: string;
  textContent?: string | null;
}
interface DomDoc {
  querySelector(sel: string): { getBoundingClientRect(): { left: number; top: number } } | null;
  elementsFromPoint?(x: number, y: number): DomEl[];
}

/** The page's own document when the app is drawn in it (the web build: the app runs in a frame of that page). */
function pageDocument(): DomDoc | null {
  const g = globalThis as unknown as { top?: { document?: DomDoc }; document?: DomDoc };
  try {
    if (g.top?.document?.querySelector) return g.top.document;
  } catch (_) {
    // another origin
  }
  try {
    return g.document?.querySelector ? g.document : null;
  } catch (_) {
    return null;
  }
}

/** The labels of the full-window catcher and the pointing bar, which the element search skips. */
export const CATCHER = "Tap the part of the app you mean";
export const POINTING_BAR = "Pointing";

const clip = (s: string | null | undefined, n: number): string | null => {
  const t = (s ?? "").replace(/\s+/g, " ").trim();
  return t === "" ? null : t.length > n ? t.slice(0, n) : t;
};

const ACTIONABLE = ["button", "link", "textbox", "tab", "checkbox", "switch", "radio", "menuitem", "combobox", "searchbox", "slider", "option"]
  .map((r) => `[role="${r}"]`)
  .concat(["button", "a[href]", "input", "textarea", "select"])
  .join(",");

const IMPLICIT_ROLE: Record<string, string> = { BUTTON: "button", A: "link", INPUT: "textbox", TEXTAREA: "textbox", IMG: "img", SELECT: "combobox" };

/** What is under a point of the app's surface: its accessibility label and role, and its visible text. */
function elementAt(x: number, y: number): { label: string | null; role: string | null; text: string | null } {
  const none = { label: null, role: null, text: null };
  const doc = pageDocument();
  if (!doc?.elementsFromPoint) return none;
  try {
    const root = doc.querySelector("#app .nsh-root");
    const box = root?.getBoundingClientRect() ?? { left: 0, top: 0 };
    const stack = doc.elementsFromPoint(box.left + x, box.top + y);
    const skip = (el: DomEl) =>
      !!el.closest(`[aria-label="${CATCHER}"]`) ||
      !!el.closest(`[aria-label="${POINTING_BAR}"]`) ||
      // the layer that holds the catcher and the bar, and everything around it
      !!el.querySelector?.(`[aria-label="${CATCHER}"]`);
    const hit = stack.find((el) => !skip(el));
    if (!hit) return none;
    // The control under the point (a button, a link, a field), else the nearest labelled part.
    const control = hit.closest(ACTIONABLE);
    const labelled = hit.closest("[aria-label]");
    const target = control && (!labelled || control === labelled || control.contains?.(labelled)) ? control : (labelled ?? hit);
    const role = target.getAttribute("role") ?? IMPLICIT_ROLE[target.tagName ?? ""] ?? null;
    const label = clip(target.getAttribute("aria-label") ?? labelled?.getAttribute("aria-label"), 200);
    const text = clip(target.innerText ?? target.textContent, 200) ?? clip(hit.innerText ?? hit.textContent, 200);
    return { label, role: role === "presentation" || role === "none" ? null : clip(role, 40), text };
  } catch (_) {
    return none;
  }
}

/** The tap that ends pointing: it is not passed on to the app; what is under it is recorded. */
export function pointAt(x: number, y: number): void {
  if (!pointing()) return;
  const found = elementAt(x, y);
  const size = windowSize();
  const fit = (n: number) => Math.max(1, Math.min(10000, Math.round(n)));
  const p: DevPointed = {
    route: (currentRoute() || "/").slice(0, 512),
    label: found.label,
    role: found.role,
    component: null,
    text: found.text,
    viewport: { width: fit(size.width), height: fit(size.height) },
    theme: colorScheme() === "dark" ? "dark" : "light",
  };
  batch(() => {
    pointed.set(p);
    pointing.set(false);
    devOpen.set(true);
  });
}

export const pointedWords = (p: DevPointed): string => `You pointed at: ${p.label ?? p.text ?? p.role ?? "a part of the page"} on ${p.route}`;

// --- A request's actions (0221 rule 9, 0222 rules 18 to 20) -------------------------------------------------------

/** Replaces a request with the server's answer and refreshes the list (the budget changes with a build). */
async function after(r: DevRequest | undefined): Promise<void> {
  if (r) merge(r);
  await loadRequests();
}

export async function answerQuestions(id: string, answers: { id: string; answer: string }[]): Promise<void> {
  await after(await api.answerDevRequest(id, answers));
}

export async function retryShape(id: string): Promise<void> {
  await after(await api.shapeDevRequest(id));
}

/** Build it: approves the plan (edited or not) and says what happens next. */
export async function approve(id: string, plan?: DevPlanInput): Promise<string> {
  const f = await api.approveDevRequest(id, plan);
  await after(f.request);
  return dispatchWords(f);
}

export async function editRequest(id: string, t: string, d: string): Promise<void> {
  await after(await api.editDevRequest(id, { title: t, description: d }));
}

export async function askForChange(id: string, message: string): Promise<string> {
  const f = await api.reviseDevRequest(id, message);
  await after(f.request);
  return dispatchWords(f);
}

export async function looksGood(id: string): Promise<void> {
  await after(await api.looksGood(id));
}

export async function setLane(id: string, lane: "ui" | "wide"): Promise<void> {
  await after(await api.setDevLane(id, lane));
}

export async function cancelRequest(id: string): Promise<void> {
  try {
    await api.cancelDevRequest(id);
    await loadRequests();
  } catch (e) {
    requestsError.set(actionError(e));
  }
}

/** Splits the lines of an edited plan field: one item a line, empty ones dropped. */
export const lines = (s: string, most: number): string[] =>
  s
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l !== "")
    .slice(0, most);

// --- Trying a build (spec 0100) -----------------------------------------------------------------------------------

/** Reloads the page so the other build loads. nsh has no call for it; the window that holds the app does. */
function reload(): boolean {
  try {
    const g = globalThis as unknown as { parent?: { location?: { reload?: () => void } }; location?: { reload?: () => void } };
    const target = g.parent?.location?.reload ? g.parent.location : g.location;
    if (target?.reload) {
      target.reload();
      return true;
    }
  } catch (_) {
    // fall through
  }
  return false;
}

/** Switches this session to a request's canary build, then reloads. */
export async function tryBuild(canaryId: string): Promise<void> {
  canaryBusy.set(canaryId);
  canaryError.set(null);
  try {
    await api.setCanary(canaryId);
    if (!reload()) reloadNeeded.set(true);
  } catch (e) {
    canaryError.set(e instanceof ApiError && e.status === 404 ? "That build is not available any more." : describeError(e));
  } finally {
    canaryBusy.set(null);
  }
}

/** Back to the normal build, then reload. */
export async function backToNormal(): Promise<void> {
  canaryBusy.set("normal");
  canaryError.set(null);
  try {
    await api.clearCanary();
    if (!reload()) reloadNeeded.set(true);
  } catch (e) {
    canaryError.set(describeError(e));
  } finally {
    canaryBusy.set(null);
  }
}

export function reloadNow(): void {
  if (!reload()) reloadNeeded.set(true);
}

// --- People (spec 0223) -----------------------------------------------------------------------------------------

export const people = signal<DevAccessList | null>(null);
export const peopleStatus = signal<"idle" | "loading" | "ready" | "error">("idle");
export const peopleError = signal<string | null>(null);
export const changes = signal<DevAccessChange[]>([]);

export async function loadPeople(): Promise<void> {
  if (!isOperator()) return;
  peopleStatus.set("loading");
  try {
    const [list, audit] = await Promise.all([api.devAccess(), api.devAccessAudit(50)]);
    batch(() => {
      people.set(list);
      changes.set(audit);
      peopleError.set(null);
      peopleStatus.set("ready");
    });
  } catch (e) {
    batch(() => {
      peopleError.set(describeError(e));
      peopleStatus.set("error");
    });
  }
}

export const ROLE_WORDS: Record<DevRole, string> = { shaper: "Shaper", engineer: "Engineer" };
export const ROLE_LINES: Record<DevRole, string> = {
  shaper: "Shapers describe changes and try them. Only the app's screens can change.",
  engineer: "Engineers can also allow bigger changes and review everyone's requests.",
};

/** "" is the default; anything else must be a whole number from 0 to 1000. */
export function parseRuns(s: string): number | null | "bad" {
  const t = s.trim();
  if (t === "") return null;
  if (!/^\d{1,4}$/.test(t)) return "bad";
  const n = Number(t);
  return n > 1000 ? "bad" : n;
}
export const BAD_RUNS = "Monthly builds must be a whole number from 0 to 1000, or empty for the default.";

/** The refusals of the access routes in plain words (0223 rule 10). */
export function accessError(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.code === "unknown_workspace") return "That workspace does not exist.";
    if (e.code === "already_listed") return "This person is already on the list.";
    if (e.code === "invalid_request") {
      if (/monthly/i.test(e.message)) return BAD_RUNS;
      if (/tenant|workspace|slug/i.test(e.message)) return "That workspace does not exist.";
      return "That email address does not look right.";
    }
    if (e.code === "wrong_state") return "This person is listed in the server settings. Change them there.";
  }
  return describeError(e);
}

export async function addPerson(input: { tenant_slug: string; email: string; role: DevRole; monthly_runs: number | null }): Promise<void> {
  const { monthly_runs, ...rest } = input;
  await api.addDevAccess(monthly_runs === null ? rest : input);
  await loadPeople();
}

export async function changePerson(id: string, body: { role?: DevRole; monthly_runs?: number | null }): Promise<void> {
  await api.changeDevAccess(id, body);
  await loadPeople();
}

export async function removePerson(id: string): Promise<void> {
  await api.removeDevAccess(id);
  await loadPeople();
}

const runsWord = (n: number | null): string => (n === null ? "default" : String(n));

/** One line of the Changes list (0223 rule 11). */
export function changeWords(c: DevAccessChange): string {
  const head = `${when(c.at)}: ${c.by}`;
  if (c.action === "added") return `${head} added ${c.email} (${c.tenant_slug}) as ${c.role ? ROLE_WORDS[c.role] : "someone"}`;
  if (c.action === "removed") return `${head} removed ${c.email}`;
  const parts: string[] = [];
  if (c.role_before !== c.role && c.role_before && c.role) parts.push(`${c.email} from ${ROLE_WORDS[c.role_before]} to ${ROLE_WORDS[c.role]}`);
  if (c.monthly_runs_before !== c.monthly_runs)
    parts.push(`${parts.length ? "monthly builds" : `${c.email}'s monthly builds`} from ${runsWord(c.monthly_runs_before)} to ${runsWord(c.monthly_runs)}`);
  return `${head} changed ${parts.length ? parts.join(" and ") : c.email}`;
}

// --- Sign out ---------------------------------------------------------------------------------------------------

export function resetDev(): void {
  stopPolling();
  batch(() => {
    devOpen.set(false);
    panelTab.set("requests");
    requests.set([]);
    budget.set(null);
    requestsStatus.set("idle");
    requestsError.set(null);
    scope.set("mine");
    histories.set({});
    kind.set(null);
    title.set("");
    description.set("");
    pointed.set(null);
    pointing.set(false);
    filing.set(false);
    fileError.set(null);
    filed.set(null);
    canaryBusy.set(null);
    canaryError.set(null);
    reloadNeeded.set(false);
    devUnread.set(0);
    newItems.set([]);
    highlighted.set(null);
    people.set(null);
    peopleStatus.set("idle");
    peopleError.set(null);
    changes.set([]);
  });
  unreadOf = null;
}
