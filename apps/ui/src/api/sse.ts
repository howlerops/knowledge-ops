// A parser for text/event-stream. There is no EventSource in the nsh web runtime, so
// the client reads the response body and feeds the text here.

export interface SseFrame {
  event: string;
  data: string;
}

/** Incremental: push decoded text in, get the complete frames back. */
export class SseParser {
  private buf = "";

  push(text: string): SseFrame[] {
    this.buf += text.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
    const frames: SseFrame[] = [];
    for (;;) {
      const end = this.buf.indexOf("\n\n");
      if (end < 0) break;
      const raw = this.buf.slice(0, end);
      this.buf = this.buf.slice(end + 2);
      const frame = parseFrame(raw);
      if (frame) frames.push(frame);
    }
    return frames;
  }
}

function parseFrame(raw: string): SseFrame | null {
  let event = "message";
  const data: string[] = [];
  for (const line of raw.split("\n")) {
    if (line === "" || line.startsWith(":")) continue; // blank or keep-alive comment
    const colon = line.indexOf(":");
    const field = colon < 0 ? line : line.slice(0, colon);
    let value = colon < 0 ? "" : line.slice(colon + 1);
    if (value.startsWith(" ")) value = value.slice(1);
    if (field === "event") event = value;
    else if (field === "data") data.push(value);
  }
  if (data.length === 0) return null;
  return { event, data: data.join("\n") };
}
