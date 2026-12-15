import { effect, resource, Scroll, signal, Text, untracked, Video, View } from "nsh";
import type { VideoRef } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { describeError } from "../api";
import { activeIndex, formatTime, loadTranscript, spokenTime, timedParagraphs, videoSource } from "../state/video";
import type { TimedParagraph } from "../state/video";
import { touchMin } from "../state/shell";
import { location, replace } from "../state/router";
import { FOCUS } from "./Button";
import { TC } from "./motion";
import { ErrorLine } from "./Text";

// A video in the vault (spec 0214): the video, and under it what was said, a paragraph at a time with the time it
// starts. A tap on a paragraph moves the video there; the paragraph being said is marked as the video plays. The
// video plays from the file's own address, which answers byte ranges, so seeking loads only that part.

/** What the player needs of a vault item (a `FileDetail` or a list row). */
export interface VideoItem {
  id: string;
  name: string;
  mime: string;
  extraction: { state: string; why?: string };
}

/** How the transcript stands, said plainly. `null` when there are paragraphs to show. */
function transcriptNote(state: string, why: string | null, count: number): string | null {
  if (state === "pending") return "The transcript is being made. It shows here when it's ready.";
  if (state === "failed") return `The transcript could not be made${why ? `: ${why}` : "."}`;
  if (state === "none") return why ? `No transcript: ${why}.` : "No transcript for this video.";
  if (count === 0) return "Nothing was said in this video.";
  return null;
}

export function VideoPlayer(props: { item: VideoItem; maxTranscriptHeight?: number }) {
  // Loaded again for another file, and when its reading has moved on (pending to done).
  const key = () => `${props.item.id}|${props.item.extraction.state}`;
  const source = resource(
    () => props.item.id,
    (id) => videoSource(id),
  );
  const transcript = resource(key, () => loadTranscript(props.item.id));
  const position = signal(0);
  const duration = signal<number | null>(null);
  const playError = signal<string | null>(null);
  let player: VideoRef | undefined;

  const paragraphs = (): TimedParagraph[] => {
    const t = transcript();
    if (!t) return [];
    // The last paragraph runs to the end once the video's length is known.
    const d = duration();
    if (d === null || t.paragraphs.length === 0) return t.paragraphs;
    return timedParagraphs(
      t.paragraphs.map((p) => `[${formatTime(p.startMs)}] ${p.text}`).join("\n\n"),
      d,
    );
  };
  const current = () => activeIndex(paragraphs(), position());
  const note = () => {
    const t = transcript();
    return t ? transcriptNote(t.state, t.why, t.paragraphs.length) : null;
  };

  const seek = (ms: number) => {
    position.set(ms);
    player?.seek(ms / 1000);
  };

  // A start time in the address (`/vault/<id>?t=<seconds>`, from "Play from 12:40" under a cited source): taken once,
  // applied when the video's length is known (a seek before that is lost), then taken out of the address, so a reload
  // or another tab of the sheet does not jump back there.
  let startAt: number | null = null;
  const applyStart = () => {
    if (startAt === null || duration() === null || !player) return;
    const ms = startAt;
    startAt = null;
    seek(ms);
    const loc = untracked(location);
    if (loc.screen === "vault" && loc.item === props.item.id && loc.at != null) replace({ ...loc, at: null });
  };
  effect(() => {
    const loc = location();
    if (loc.screen !== "vault" || loc.item !== props.item.id || loc.at == null) return;
    untracked(() => {
      startAt = loc.at! * 1000;
      applyStart();
    });
  });

  return (
    <View class="gap-3" testID="video-player">
      <View
        class="w-full overflow-hidden rounded-(--radius-card) border border-border bg-surface-2"
        style={{ aspectRatio: 16 / 9 }}
      >
        <If when={source()}>
          {(s) => (
            <Video
              src={s().url}
              paused
              controls
              class="flex-1"
              accessibilityLabel={`Video: ${props.item.name}`}
              ref={(r: VideoRef) => {
                player = r;
              }}
              onLoad={(e) => {
                duration.set(Math.round(e.duration * 1000));
                applyStart();
              }}
              onProgress={(e) => position.set(Math.round(e.currentTime * 1000))}
              onError={() => playError.set("This video can't be played here. Download it to watch it.")}
            />
          )}
        </If>
      </View>
      <ErrorLine message={playError() ?? (source.error() ? describeError(source.error()) : null)} />

      <View class="gap-1">
        <Text class="text-(length:--fs-meta) leading-(--lh-meta) font-semibold text-text-2" role="header">
          Transcript
        </Text>
        <ErrorLine message={transcript.error() ? describeError(transcript.error()) : null} />
        <If when={note()}>
          {(n) => <Text class="text-(length:--fs-ui) leading-(--lh-ui) text-text-2">{n()}</Text>}
        </If>
        <If when={paragraphs().length > 0}>
          <Scroll class="flex-none" style={{ maxHeight: props.maxTranscriptHeight ?? 240 }} testID="video-transcript">
            <View class="gap-0.5 py-1">
              <Each of={paragraphs()} key={(p) => `${p.startMs}:${p.text.slice(0, 24)}`}>
                {(p, i) => (
                  <BaseButton
                    onPress={() => seek(p().startMs)}
                    accessibilityLabel={`Play from ${spokenTime(p().startMs)}: ${p().text}`}
                    accessibilityState={{ selected: current() === i() }}
                    style={{ minHeight: touchMin() }}
                    class={`flex-row items-start gap-3 rounded-(--radius-control) px-2 py-1.5 ${TC()} ${FOCUS} ${
                      current() === i() ? "bg-accent-soft" : "hover:bg-surface-2 active:bg-surface-2"
                    }`}
                  >
                    <Text
                      class={`w-14 flex-none pt-px text-right font-mono text-(length:--fs-meta) leading-(--lh-ui) ${
                        current() === i() ? "font-semibold text-text" : "text-accent"
                      }`}
                    >
                      {formatTime(p().startMs)}
                    </Text>
                    <Text class="flex-1 text-(length:--fs-ui) leading-(--lh-ui) text-text">{p().text}</Text>
                  </BaseButton>
                )}
              </Each>
            </View>
          </Scroll>
        </If>
      </View>
    </View>
  );
}
