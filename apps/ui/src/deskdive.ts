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
  version: "0.2.0",
  tag: "v0.2.0",
  /** The commit the tag points to. */
  commit: "2fbecbb10422d497c9d5ae5f5815acf7d56155dc",
  releaseUrl: "https://github.com/lymvista/DeskDive/releases/tag/v0.2.0",
  sourceUrl: "https://github.com/lymvista/DeskDive/tree/2fbecbb10422d497c9d5ae5f5815acf7d56155dc",
  checkedOn: "2026-12-21",
  archives: [
    {
      name: "deskdive-aarch64-apple-darwin.tar.gz",
      platform: "Mac with Apple silicon",
      sha256: "802743addebe9cde0065f05ea455c17839fce33777377797c88b1e26f228e141",
    },
    {
      name: "deskdive-x86_64-apple-darwin.tar.gz",
      platform: "Mac with an Intel processor",
      sha256: "8bcbb7e44f5129c4c5af90068972d70e34acc48fa96226032d9e606c34e341d1",
    },
    {
      name: "deskdive-x86_64-unknown-linux-gnu.tar.gz",
      platform: "Linux, x86-64",
      sha256: "d77d7b266f1df1806b992d9117a46d8fe3264861ad11ae7c17d39a49abf9e8d7",
    },
    {
      name: "deskdive-aarch64-unknown-linux-gnu.tar.gz",
      platform: "Linux, ARM",
      sha256: "3245ad8b6583a930811116f63da3852c9cdec711f7fb67c860182db898baf3db",
    },
    {
      name: "deskdive-x86_64-pc-windows-msvc.zip",
      platform: "Windows, x86-64",
      sha256: "07839b1f4daf89af3c54433199cb75aa98614dab1bc627297d283ec09cffc4dc",
    },
  ],
};
