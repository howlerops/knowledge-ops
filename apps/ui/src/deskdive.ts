// The DeskDive release that Settings > Connect your agent points to (spec 0234, ADR 0024). DeskDive is a third-party
// project (github.com/lymvista/DeskDive) that the person runs on their own computer; we never ship, install or run it.
// The release is pinned: bump it by hand only after reading what changed, and update the table in spec 0234 and
// docs/CONNECT-YOUR-AGENT.md in the same change (tests/connect-agent.test.mjs checks that all three agree).

export interface DeskDiveArchive {
  /** The file name on the release page. */
  name: string;
  /** Which computer it is for, in plain words. */
  platform: string;
  /** SHA-256 of the archive, lower-case hex. */
  sha256: string;
}

export const DESKDIVE: {
  version: string;
  tag: string;
  commit: string;
  releaseUrl: string;
  sourceUrl: string;
  checkedOn: string;
  archives: DeskDiveArchive[];
} = {
  version: "0.1.1",
  tag: "v0.1.1",
  /** The commit the tag points to. */
  commit: "be48bd3d716615f765a2e1aa64448529c4462b68",
  releaseUrl: "https://github.com/lymvista/DeskDive/releases/tag/v0.1.1",
  sourceUrl: "https://github.com/lymvista/DeskDive/tree/be48bd3d716615f765a2e1aa64448529c4462b68",
  checkedOn: "2026-12-16",
  archives: [
    {
      name: "deskdive-aarch64-apple-darwin.tar.gz",
      platform: "Mac with Apple silicon",
      sha256: "90bcf4637cf88829587b4e67268bb7958516a316461098416089cd71bb0ff33b",
    },
    {
      name: "deskdive-x86_64-apple-darwin.tar.gz",
      platform: "Mac with an Intel processor",
      sha256: "da99a699930dc677635dd26c7cc6ddc9b213718ae67a70a7c748338535974c4a",
    },
    {
      name: "deskdive-x86_64-unknown-linux-gnu.tar.gz",
      platform: "Linux, x86-64",
      sha256: "ebb8591c4d5ad9162a573a27c77b3a92f683c9c4c201f3abbb297a6e880d205e",
    },
    {
      name: "deskdive-aarch64-unknown-linux-gnu.tar.gz",
      platform: "Linux, ARM",
      sha256: "e8be60a0e18230ee0216bdf001dd0afdf072f5330a7d4f264de3d03891dd2136",
    },
    {
      name: "deskdive-x86_64-pc-windows-msvc.zip",
      platform: "Windows, x86-64",
      sha256: "f211f2584bbdc108ab5c7c7e63bcfaae65d488120d64c0b60f7583da16d6e628",
    },
  ],
};
