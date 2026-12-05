// Settings > Models (spec 0038): the tenant's model provider, the examples with our evidence,
// the form in the selected example, the test of it, and saving. The API key is write-only: it
// lives in `apiKey` while it is typed, goes to the server once, and is cleared; nothing here
// ever receives one back.

import { batch, signal } from "nsh";
import { api, ApiError, describeError } from "../api";
import type {
  CurrentModel,
  ModelEvaluation,
  ModelPreset,
  ModelSettingsInput,
  ModelSettingsView,
  ModelTestInput,
  ModelTestResult,
} from "../api";

export const view = signal<ModelSettingsView | null>(null);
export const current = signal<CurrentModel | null>(null);
export const status = signal<"idle" | "loading" | "ready" | "error" | "forbidden">("idle");
export const loadError = signal<string | null>(null);

/** The example whose form is open, or null. */
export const selected = signal<string | null>(null);
export const model = signal("");
export const baseUrl = signal("");
export const apiKey = signal("");
export const agreement = signal(false);
/** A key is saved for the selected example and the admin chose Replace. */
export const replacing = signal(false);

export const testing = signal(false);
/** The last test, with the form values it was for (a later edit makes it stale). */
export const testOutcome = signal<{ fp: string; result: ModelTestResult | null; message: string | null } | null>(null);
export const saving = signal(false);
export const saveError = signal<{ code: string; message: string } | null>(null);
export const notice = signal<string | null>(null);
export const resetAsk = signal(false);
export const resetting = signal(false);

// --- Text ------------------------------------------------------------------------------------

const NAMES: Record<string, string> = {
  anthropic: "Anthropic",
  openai: "OpenAI",
  zai: "Z.ai",
  "openai-compat": "OpenAI-compatible",
  mock: "Test model",
  "self-hosted": "Self-hosted",
  custom: "Custom",
};

/** How a provider id or preset id reads in the page ("zai" becomes "Z.ai"). */
export function providerName(id: string): string {
  const known = NAMES[id];
  if (known) return known;
  const words = id.replace(/[_-]+/g, " ").trim();
  return words === "" ? id : words.charAt(0).toUpperCase() + words.slice(1);
}

export function presetName(p: ModelPreset): string {
  return p.name ?? providerName(p.id);
}

export function baseEditable(p: ModelPreset): boolean {
  return p.base_url_editable ?? (p.id === "self-hosted" || p.id === "custom");
}

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** "2026-12-02" (or a full timestamp) as "2 Dec 2026"; anything else as it came. */
export function shortDate(iso: string): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(iso);
  if (!m) return iso;
  const month = MONTHS[Number(m[2]) - 1];
  return month ? `${Number(m[3])} ${month} ${m[1]}` : iso;
}

function duration(seconds: number): string {
  if (seconds < 90) return `about ${Math.max(1, Math.round(seconds))} seconds`;
  const minutes = Math.round(seconds / 60);
  return `about ${minutes} minutes`;
}

/**
 * What we ran, said exactly. A model where every run passed every check: "3 of 3 runs fully
 * passed, 33 checks" (the checks of one run). Otherwise the totals say how close it came.
 * Never a recommendation: the line states a result, not a promise.
 */
export function evaluationLine(e: ModelEvaluation | null): string {
  if (e === null) return "Not evaluated by us yet";
  const runs = `${e.fully_green_runs} of ${e.runs} ${e.runs === 1 ? "run" : "runs"} fully passed`;
  const perRun = e.runs > 0 ? Math.round(e.checks_total / e.runs) : e.checks_total;
  const checks =
    e.fully_green_runs === e.runs ? `${perRun} checks` : `${e.checks_passed} of ${e.checks_total} checks passed`;
  const parts = [runs, checks];
  if (e.mean_seconds > 0) parts.push(`${duration(e.mean_seconds)} per run`);
  if (e.last_run) parts.push(shortDate(e.last_run));
  return `Evaluated by us: ${parts.join(", ")}`;
}

/** One plain sentence per kind of failure the test reports. */
export function testErrorSentence(kind: string | null | undefined): string {
  switch (kind) {
    case "unauthorized":
      return "The provider did not accept the key. Check that it is correct and that it can use this model.";
    case "not_found":
      return "The provider does not know this model or address. Check the model name and the base URL.";
    case "rate_limited":
      return "The provider is limiting requests right now. Wait a moment and test again.";
    case "unreachable":
      return "The server could not reach the provider. Check the base URL; if the server cannot reach it from where it runs, you can save without testing.";
    case "bad_response":
      return "The provider answered, but not in a form we could read. It may not be compatible with the OpenAI interface.";
    default:
      return "The test did not succeed.";
  }
}

// --- Loading ---------------------------------------------------------------------------------

export async function loadModels(): Promise<void> {
  status.set("loading");
  try {
    const [v, c] = await Promise.all([api.modelSettings(), api.currentModel()]);
    batch(() => {
      view.set(v);
      current.set(c);
      loadError.set(null);
      status.set("ready");
    });
  } catch (e) {
    batch(() => {
      if (e instanceof ApiError && e.status === 403) {
        status.set("forbidden");
      } else {
        loadError.set(describeError(e));
        status.set("error");
      }
    });
  }
}

export function resetModelsState(): void {
  batch(() => {
    view.set(null);
    current.set(null);
    status.set("idle");
    loadError.set(null);
    selected.set(null);
    clearForm();
    notice.set(null);
    resetAsk.set(false);
  });
}

// --- The form --------------------------------------------------------------------------------

function clearForm(): void {
  model.set("");
  baseUrl.set("");
  apiKey.set("");
  agreement.set(false);
  replacing.set(false);
  testOutcome.set(null);
  saveError.set(null);
  testing.set(false);
  saving.set(false);
}

export const selectedPreset = (): ModelPreset | null => view()?.presets.find((p) => p.id === selected()) ?? null;

/** The saved choice, when it is for the example that is open. */
const savedHere = () => {
  const s = view()?.settings;
  return s && s.preset === selected() ? s : null;
};

/** A key is saved for the open example (the saved key belongs to the saved choice only). */
export const keySavedHere = (): boolean => view()?.key_set === true && savedHere() !== null;

export function choose(id: string): void {
  const v = view();
  const p = v?.presets.find((x) => x.id === id);
  if (!v || !p || selected() === id) return;
  const s = v.settings && v.settings.preset === id ? v.settings : null;
  batch(() => {
    clearForm();
    notice.set(null);
    selected.set(id);
    model.set(s ? s.model : p.suggested_model);
    baseUrl.set(s ? (s.base_url ?? "") : (p.base_url ?? ""));
    agreement.set(s ? s.covered_by_agreement : false);
  });
}

/** True when the address is the admin's to enter. */
const needsAddress = () => {
  const p = selectedPreset();
  return p !== null && baseEditable(p);
};

/** The example is self-hosted, which needs no agreement and may need no key. */
export const isSelfHosted = () => selected() === "self-hosted";

/** What stands between the form and a test or a save, in words; null when nothing does. */
export function missing(): string | null {
  if (model().trim() === "") return "Enter the model name.";
  if (needsAddress() && baseUrl().trim() === "") return "Enter the base URL.";
  if (!isSelfHosted() && !keySavedHere() && apiKey() === "") return "Enter the API key for this provider.";
  return null;
}

/** The values a test depends on (the agreement does not change what the provider answers). */
const fingerprint = () => JSON.stringify([selected(), needsAddress() ? baseUrl().trim() : "", model().trim(), apiKey()]);

/** The last test, only while it is still for what the form says. */
export const freshTest = () => {
  const t = testOutcome();
  return t !== null && t.fp === fingerprint() ? t : null;
};

/** A test of the current values succeeded: the provider answered with structured output. */
export const testPassed = (): boolean => {
  const r = freshTest()?.result;
  return r !== null && r !== undefined && r.ok && r.structured_output;
};

function testBody(): ModelTestInput {
  const body: ModelTestInput = { preset: selected() ?? "", model: model().trim() };
  if (needsAddress()) body.base_url = baseUrl().trim();
  if (apiKey() !== "") body.api_key = apiKey();
  return body;
}

export async function runTest(): Promise<void> {
  if (testing() || missing() !== null) return;
  const fp = fingerprint();
  batch(() => {
    testing.set(true);
    testOutcome.set(null);
    notice.set(null);
    saveError.set(null);
  });
  try {
    const result = await api.testModel(testBody());
    testOutcome.set({ fp, result, message: null });
  } catch (e) {
    const message =
      e instanceof ApiError && e.status === 429
        ? "The test was run a moment ago. Wait a few seconds and try again."
        : describeError(e);
    testOutcome.set({ fp, result: null, message });
  } finally {
    testing.set(false);
  }
}

function saveBody(): ModelSettingsInput {
  const body: ModelSettingsInput = { preset: selected() ?? "", model: model().trim() };
  if (needsAddress()) body.base_url = baseUrl().trim();
  if (!isSelfHosted()) body.covered_by_agreement = agreement();
  if (apiKey() !== "") body.api_key = apiKey();
  return body;
}

/** Saves the form. Without a passing test only when the admin chose "Save without testing". */
export async function save(): Promise<void> {
  if (saving() || missing() !== null) return;
  batch(() => {
    saving.set(true);
    saveError.set(null);
    notice.set(null);
  });
  try {
    await api.saveModelSettings(saveBody());
    const [v, c] = await Promise.all([api.modelSettings(), api.currentModel()]);
    batch(() => {
      view.set(v);
      current.set(c);
      // The key has gone to the server; forget it here.
      apiKey.set("");
      replacing.set(false);
      testOutcome.set(null);
      notice.set(`Saved. Answers now come from ${c.model}.`);
    });
  } catch (e) {
    saveError.set(
      e instanceof ApiError ? { code: e.code, message: e.message } : { code: "error", message: describeError(e) },
    );
  } finally {
    saving.set(false);
  }
}

export async function resetToDefault(): Promise<void> {
  if (resetting()) return;
  resetting.set(true);
  saveError.set(null);
  try {
    await api.resetModelSettings();
    const [v, c] = await Promise.all([api.modelSettings(), api.currentModel()]);
    batch(() => {
      view.set(v);
      current.set(c);
      selected.set(null);
      clearForm();
      resetAsk.set(false);
      notice.set("Back to the server's default model.");
    });
  } catch (e) {
    saveError.set({ code: "error", message: describeError(e) });
  } finally {
    resetting.set(false);
  }
}
