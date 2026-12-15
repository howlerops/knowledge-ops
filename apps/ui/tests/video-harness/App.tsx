// The video player on its own (spec 0214), for `tests/video.test.mjs`: the vault's file sheet is not wired to it yet,
// so the test builds this page (`nsh package tests/video-harness/App.tsx --target web`, with the `nsh.json` the test
// writes from the app's) and opens it against the mock API. The page draws the player as the file sheet will: in a
// strong glass panel over the page, in the app's look and theme.
import { mount, Scroll, Text, View } from "nsh";
import { installTheme } from "../../src/state/custom";
import { VideoPlayer } from "../../src/ui/VideoPlayer";

const ITEM = {
  id: "f-video",
  name: "Weekly standup.webm",
  mime: "video/webm",
  extraction: { state: "done" },
};

function Harness() {
  installTheme();
  return (
    <View class="flex-1 bg-bg">
      <Scroll class="flex-1">
        <View class="w-full items-center p-4">
          <View
            role="region"
            accessibilityLabel="File"
            class="w-full gap-3 rounded-(--radius-card) border border-glass-border bg-glass-strong p-4"
            style={{ maxWidth: 440 }}
          >
            <Text class="text-(length:--fs-h2) leading-(--lh-h2) font-semibold text-text">{ITEM.name}</Text>
            <VideoPlayer item={ITEM} />
          </View>
        </View>
      </Scroll>
    </View>
  );
}

mount(Harness);
