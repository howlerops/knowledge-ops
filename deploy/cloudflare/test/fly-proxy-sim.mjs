// A stand-in for Fly's proxy in front of a Machine that may be stopped, for the local edge test
// (apps/ui/tests/edge.test.mjs). It forwards every HTTP request to the backend port; while
// nothing listens there (the Machine is "stopped") it holds the request and tries again every
// 50 ms, for up to two minutes, as Fly's proxy holds a request while it starts a Machine. It logs
// every request that reaches it, so a test can tell what the edge answered by itself.
//
// One path is answered by the stand-in itself, as if by the origin: GET /v1/edge-probe/stream
// sends five chunks 300 ms apart, to check that a response is streamed through the Worker and
// not buffered.
import http from "node:http";

const HOLD_MS = 120000;
const RETRY_MS = 50;

export async function startFlyProxySim({ backendPort, host = "127.0.0.1" }) {
  const log = []; // { method, url, at }
  const server = http.createServer(async (req, res) => {
    log.push({ method: req.method, url: req.url, at: Date.now() });
    if (req.method === "GET" && req.url === "/v1/edge-probe/stream") {
      res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store" });
      for (let i = 0; i < 5; i++) {
        res.write(`data: ${i}\n\n`);
        await new Promise((r) => setTimeout(r, 300));
      }
      res.end();
      return;
    }
    const chunks = [];
    for await (const c of req) chunks.push(c);
    const body = Buffer.concat(chunks);
    const started = Date.now();
    const attempt = () => {
      const up = http.request(
        { host, port: backendPort, method: req.method, path: req.url, headers: req.headers, agent: false },
        (r) => {
          res.writeHead(r.statusCode ?? 502, r.rawHeaders);
          r.pipe(res);
        },
      );
      up.on("error", (e) => {
        if (["ECONNREFUSED", "ECONNRESET"].includes(e.code) && Date.now() - started < HOLD_MS && !res.headersSent) {
          setTimeout(attempt, RETRY_MS);
        } else if (!res.headersSent) {
          res.writeHead(502, { "content-type": "text/plain" });
          res.end(`fly-proxy-sim: ${e.code}`);
        } else {
          res.destroy(e);
        }
      });
      up.end(body);
    };
    attempt();
  });
  await new Promise((resolve) => server.listen(0, host, resolve));
  const { port } = server.address();
  return {
    url: `http://${host}:${port}`,
    port,
    log,
    /** Requests logged since `since` (a Date.now() value) whose path (no query) is `path`. */
    seen: (path, since = 0) => log.filter((e) => e.at >= since && e.url.split("?")[0] === path),
    close: () => new Promise((resolve) => { server.closeAllConnections?.(); server.close(() => resolve()); }),
  };
}
