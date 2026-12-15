import { Canvas, cleanup, host, Path2D, signal, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { api, ApiError } from "../api";
import { FOCUS } from "./Button";
import { TC } from "./motion";
import type { Tone } from "./tokens";

// Voice input (spec 0213). The page host records (apps/ui/host.js, `record.*`; docs/spikes/0213-host-recorder.md),
// the server turns the recording into text (`POST /v1/speech/transcribe`), and the text goes into the box at the
// cursor for the person to read, fix and send. Nothing is ever sent on their behalf.

/** The longest recording, as the host enforces it. */
export const MAX_RECORD_MS = 120000;
/** A press held this long records until it is released (hold to talk); a tap starts and a second tap stops. */
const HOLD_MS = 450;
/** How often the elapsed time and the level are read while recording. */
const POLL_MS = 100;

export type MicPhase = "idle" | "starting" | "recording" | "stopping" | "transcribing";

interface Kept {
  blob: Blob;
  mime: string;
}

/** What the host's `record.stop` answers. */
interface Stopped {
  mime: string;
  audio: string;
  bytes: number;
  durationMs: number;
  reason: string | null;
}

/** The host's error codes, said plainly; typing always keeps working. */
function hostMessage(e: unknown): string {
  const m = e instanceof Error ? e.message : String(e);
  if (m.includes("denied")) return "The browser didn't allow the microphone. You can keep typing.";
  if (m.includes("no_microphone")) return "No microphone was found. You can keep typing.";
  if (m.includes("busy")) return "Another recording is still running.";
  return "This browser can't record here. You can keep typing.";
}

/** The server's answers, said plainly, and whether the recording is worth trying again. */
function serverMessage(e: unknown): { text: string; retry: boolean } {
  if (e instanceof ApiError) {
    switch (e.code) {
      case "voice_unavailable":
        return { text: "Voice isn't set up for your workspace yet.", retry: false };
      case "nothing_heard":
        return { text: "Nothing was heard. Try again a little closer to the microphone.", retry: false };
      case "audio_too_large":
        return { text: "That recording is too long. Keep it under two minutes.", retry: false };
      case "unsupported_audio":
      case "unreadable_audio":
        return { text: "The recording couldn't be read. Try again, or type instead.", retry: false };
      case "quota_exceeded":
        return { text: e.message, retry: false };
      case "not_permitted_in_regulated_mode":
        return { text: "Voice isn't allowed in this workspace.", retry: false };
      default:
        break;
    }
  }
  return { text: "Couldn't turn your words into text just now.", retry: true };
}

function bytesOf(b64: string): Uint8Array {
  const raw = atob(b64);
  const out = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
  return out;
}

/** "0:07" */
export function clock(ms: number): string {
  const s = Math.floor(ms / 1000);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

/**
 * The state of one box's microphone: start, stop, cancel and try again. `onText` gets the transcript (trimmed,
 * never empty); the caller puts it into the box.
 */
export function createMic(onText: (text: string) => void) {
  const phase = signal<MicPhase>("idle");
  const elapsed = signal(0);
  const level = signal<number | null>(null);
  const error = signal<string | null>(null);
  const kept = signal<Kept | null>(null);
  let poll: ReturnType<typeof setTimeout> | undefined;
  let stopWanted = false;
  let alive = true;

  const available = () => {
    try {
      return host.available();
    } catch {
      return false;
    }
  };

  const stopPolling = () => {
    if (poll !== undefined) clearTimeout(poll);
    poll = undefined;
  };

  const watch = () => {
    stopPolling();
    poll = setTimeout(async () => {
      if (!alive || phase() !== "recording") return;
      try {
        const s = (await host.call("record.status")) as { recording: boolean; elapsedMs: number; level: number | null };
        elapsed.set(s.elapsedMs);
        level.set(s.level);
        // The host stopped at its limit (two minutes or 24 MB): what was said is kept and read.
        if (!s.recording) {
          void stop();
          return;
        }
      } catch {
        // a missed reading: the next one comes
      }
      watch();
    }, POLL_MS);
  };

  async function transcribe(k: Kept) {
    phase.set("transcribing");
    error.set(null);
    try {
      const res = await api.transcribe(k.blob, k.mime);
      const text = (res.text ?? "").trim();
      kept.set(null);
      if (text === "") error.set("Nothing was heard. Try again a little closer to the microphone.");
      else if (alive) onText(text);
    } catch (e) {
      const m = serverMessage(e);
      error.set(m.text);
      kept.set(m.retry ? k : null);
    } finally {
      phase.set("idle");
    }
  }

  async function start() {
    if (phase() !== "idle") return;
    stopWanted = false;
    error.set(null);
    kept.set(null);
    elapsed.set(0);
    level.set(null);
    phase.set("starting");
    try {
      // No time limit: the browser's permission prompt waits for the person.
      await host.call("record.start", { maxMs: MAX_RECORD_MS }, { timeout: 0 });
    } catch (e) {
      phase.set("idle");
      error.set(hostMessage(e));
      return;
    }
    if (!alive) {
      void host.call("record.cancel").catch(() => undefined);
      return;
    }
    phase.set("recording");
    if (stopWanted) void stop();
    else watch();
  }

  async function stop() {
    if (phase() === "starting") {
      stopWanted = true;
      return;
    }
    if (phase() !== "recording") return;
    phase.set("stopping");
    stopPolling();
    let r: Stopped;
    try {
      r = (await host.call("record.stop", null, { timeout: 60000 })) as Stopped;
    } catch (e) {
      phase.set("idle");
      error.set(hostMessage(e));
      return;
    }
    if (!r.audio) {
      phase.set("idle");
      error.set("Nothing was heard. Try again a little closer to the microphone.");
      return;
    }
    await transcribe({ blob: new Blob([bytesOf(r.audio)], { type: r.mime }), mime: r.mime });
  }

  function cancel() {
    stopWanted = false;
    stopPolling();
    if (phase() === "starting" || phase() === "recording" || phase() === "stopping") {
      void host.call("record.cancel").catch(() => undefined);
    }
    phase.set("idle");
    elapsed.set(0);
    level.set(null);
  }

  function retry() {
    const k = kept();
    if (k && phase() === "idle") void transcribe(k);
  }

  function dismiss() {
    error.set(null);
    kept.set(null);
  }

  cleanup(() => {
    alive = false;
    cancel();
  });

  return { phase, elapsed, level, error, kept, available, start, stop, cancel, retry, dismiss };
}

export type Mic = ReturnType<typeof createMic>;

// A microphone on the icons' 24-unit grid (`Icon.tsx` draws the same way).
const MIC_PATHS = ["M12 3.5a3 3 0 013 3v5a3 3 0 01-6 0v-5a3 3 0 013-3z", "M6 11.5a6 6 0 0012 0", "M12 17.5v3"];
let micPaths: Path2D[] | null = null;

function MicGlyph(props: { tone: Tone; size?: number }) {
  const size = () => props.size ?? 20;
  return (
    <Canvas
      accessibilityElementsHidden
      style={{ width: size(), height: size() }}
      draw={(cx) => {
        const s = size() / 24;
        cx.scale(s, s);
        micPaths ??= MIC_PATHS.map((d) => new Path2D(d));
        cx.strokeStyle = token(props.tone);
        cx.lineWidth = 1.5 / s;
        cx.lineCap = "round";
        cx.lineJoin = "round";
        for (const p of micPaths) cx.stroke(p);
      }}
    />
  );
}

/**
 * The mic button beside Send: a 44-point target around a 36-point disc. Idle it is an outlined disc with the
 * microphone (its edge 3:1, its icon in the text colour); recording it is a filled red disc with a stop square.
 * Tap to start, tap to stop; or hold to talk and let go to stop.
 */
export function MicButton(props: { mic: Mic; disabled?: boolean }) {
  const mic = props.mic;
  let held = false;
  let consumed = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const recording = () => mic.phase() === "recording" || mic.phase() === "starting";
  const busy = () => mic.phase() === "stopping" || mic.phase() === "transcribing";
  return (
    <BaseButton
      onPressDown={() => {
        consumed = false;
        held = false;
        if (mic.phase() !== "idle" || props.disabled) return;
        timer = setTimeout(() => {
          held = true;
          void mic.start();
        }, HOLD_MS);
      }}
      onPressUp={() => {
        if (timer !== undefined) clearTimeout(timer);
        timer = undefined;
        if (held) {
          held = false;
          consumed = true;
          void mic.stop();
        }
      }}
      onPress={() => {
        if (consumed) {
          consumed = false;
          return;
        }
        if (recording()) void mic.stop();
        else void mic.start();
      }}
      disabled={props.disabled || busy()}
      accessibilityLabel={recording() ? "Stop recording" : "Speak"}
      accessibilityHint={recording() ? "Your words go into the box for you to check" : "Tap to start, or hold to talk"}
      class={`h-11 w-11 items-center justify-center rounded-full ${FOCUS}`}
    >
      <View
        class={`h-9 w-9 items-center justify-center rounded-full border ${TC()} ${
          recording() ? "border-danger bg-danger" : "border-control bg-transparent hover:bg-surface-2"
        }`}
      >
        <If when={recording()} else={<MicGlyph tone={props.disabled || busy() ? "text-2" : "text"} />}>
          <View class="h-3 w-3 rounded-sm bg-surface" />
        </If>
      </View>
    </BaseButton>
  );
}

/** Ten bars of loudness; quiet ones are drawn as outlines so the meter reads without colour. */
function Meter(props: { level: number | null }) {
  const bars = 10;
  return (
    <View accessibilityElementsHidden class="flex-row items-center gap-0.5" style={{ height: 14 }}>
      {Array.from({ length: bars }, (_, i) => (
        <View
          class={`w-1 rounded-full ${(props.level ?? 0) * bars > i ? "bg-text" : "border border-control"}`}
          style={{ height: 6 + Math.round((i / (bars - 1)) * 8) }}
        />
      ))}
    </View>
  );
}

/**
 * The line above the box while the microphone is in use: a red dot, "Recording", the time, the level and Cancel;
 * then "Turning your words into text…"; or the error in one line, with Try again when the recording was kept.
 */
export function MicStatus(props: { mic: Mic }) {
  const mic = props.mic;
  const recording = () => mic.phase() === "recording" || mic.phase() === "starting";
  const working = () => mic.phase() === "stopping" || mic.phase() === "transcribing";
  return (
    <>
      <If when={recording()}>
        <View accessibilityLiveRegion="polite" class="flex-row items-center gap-2 px-2 pt-1">
          <View class="h-2.5 w-2.5 rounded-full bg-danger" />
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-danger">
            {mic.phase() === "starting" ? "Starting the microphone…" : "Recording"}
          </Text>
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text" style={{ fontVariant: ["tabular-nums"] }}>
            {`${clock(mic.elapsed())} / ${clock(MAX_RECORD_MS)}`}
          </Text>
          <If when={mic.level() !== null}>
            <Meter level={mic.level()} />
          </If>
          <View class="flex-1" />
          <BaseButton
            onPress={() => mic.cancel()}
            accessibilityLabel="Cancel recording"
            class={`h-8 items-center justify-center rounded-(--radius-pill) border border-control px-3 hover:bg-surface-2 ${FOCUS}`}
          >
            <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text">Cancel</Text>
          </BaseButton>
        </View>
      </If>
      <If when={working()}>
        <View accessibilityLiveRegion="polite" class="flex-row items-center gap-2 px-2 pt-1">
          <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Turning your words into text…</Text>
        </View>
      </If>
      <If when={mic.phase() === "idle" && mic.error()}>
        {(message) => (
          <View role="alert" class="flex-row items-center gap-2 px-2 pt-1">
            <Text class="flex-1 text-(length:--fs-meta) leading-(--lh-meta) text-danger">{message()}</Text>
            <If when={mic.kept()}>
              <BaseButton
                onPress={() => mic.retry()}
                accessibilityLabel="Try again"
                class={`h-8 items-center justify-center rounded-(--radius-pill) border border-control px-3 hover:bg-surface-2 ${FOCUS}`}
              >
                <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-medium text-text">Try again</Text>
              </BaseButton>
            </If>
            <BaseButton
              onPress={() => mic.dismiss()}
              accessibilityLabel="Dismiss"
              class={`h-8 items-center justify-center rounded-(--radius-pill) px-2 hover:bg-surface-2 ${FOCUS}`}
            >
              <Text class="text-(length:--fs-meta) leading-(--lh-meta) text-text-2">Dismiss</Text>
            </BaseButton>
          </View>
        )}
      </If>
    </>
  );
}
