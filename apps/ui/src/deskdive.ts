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
  version: "0.4.2",
  tag: "v0.4.2",
  /** The commit the tag points to. */
  commit: "d05fa9a9a4c071d33da37b86f848d7123b40ce1e",
  releaseUrl: "https://github.com/lymvista/DeskDive/releases/tag/v0.4.2",
  sourceUrl: "https://github.com/lymvista/DeskDive/tree/d05fa9a9a4c071d33da37b86f848d7123b40ce1e",
  checkedOn: "2026-12-22",
  archives: [
    {
      name: "deskdive-aarch64-apple-darwin.tar.gz",
      platform: "Mac with Apple silicon",
      sha256: "5a51ff1c7a153ad29d7fd1d96c18d95957eb6b0d099355b874853d7cc0264089",
    },
    {
      name: "deskdive-x86_64-apple-darwin.tar.gz",
      platform: "Mac with an Intel processor",
      sha256: "9656862994b1d436f0d6bd3bbc13015e988bf5081f702136807317321c7ddfb9",
    },
    {
      name: "deskdive-x86_64-unknown-linux-gnu.tar.gz",
      platform: "Linux, x86-64",
      sha256: "6c64b9d9e853a53164dc81fe7acb91f263c5de068c850fa8fd3ecc34d60ca0ec",
    },
    {
      name: "deskdive-aarch64-unknown-linux-gnu.tar.gz",
      platform: "Linux, ARM",
      sha256: "a779def48c5e4b6a57bf46b86e6bbbeb66deb7ae17766f47674a1f1da9d5843c",
    },
    {
      name: "deskdive-x86_64-pc-windows-msvc.zip",
      platform: "Windows, x86-64",
      sha256: "1f327ca41c5c63f5c1246e41d80a4d2813bb3d4949fbf4a8949c67f90bc01003",
    },
  ],
};
