import { Canvas, Path2D, token } from "nsh";
import type { Tone } from "./tokens";

// Line icons on a 24-unit grid, 1.5px stroke, round caps and joins. nsh draws no inline
// <svg>, so each icon is SVG path data painted on a Canvas with `Path2D`: the same
// drawing, vector-sharp at any pixel density, with nothing fetched. The colour is a theme
// token (`tone`), read inside the draw so it follows light and dark mode.

const STROKE = {
  send: ["M12 19V5", "M5.5 11.5L12 5l6.5 6.5"],
  plus: ["M12 5v14", "M5 12h14"],
  menu: ["M4 7h16", "M4 12h16", "M4 17h16"],
  "chevron-down": ["M6 9.5l6 6 6-6"],
  "chevron-right": ["M9.5 6l6 6-6 6"],
  "chevron-left": ["M14.5 6l-6 6 6 6"],
  "chevron-up": ["M6 14.5l6-6 6 6"],
  close: ["M6 6l12 12", "M18 6L6 18"],
  check: ["M5 12.5l4.5 4.5L19 7.5"],
  lock: ["M6.5 11h11a1.5 1.5 0 011.5 1.5v6a1.5 1.5 0 01-1.5 1.5h-11A1.5 1.5 0 015 18.5v-6A1.5 1.5 0 016.5 11z", "M8 11V8a4 4 0 018 0v3"],
  copy: ["M9.5 9h9a1.5 1.5 0 011.5 1.5v9a1.5 1.5 0 01-1.5 1.5h-9A1.5 1.5 0 018 19.5v-9A1.5 1.5 0 019.5 9z", "M16 6V5a1.5 1.5 0 00-1.5-1.5h-9A1.5 1.5 0 004 5v9a1.5 1.5 0 001.5 1.5H8"],
  retry: ["M20 12a8 8 0 11-2.4-5.7", "M20 4v4.5h-4.5"],
  search: ["M11 4.5a6.5 6.5 0 100 13 6.5 6.5 0 000-13z", "M16 16l4.5 4.5"],
  book: ["M4 5.5c2.4-1 5.6-1 8 .8 2.4-1.8 5.6-1.8 8-.8v13c-2.4-1-5.6-1-8 .8-2.4-1.8-5.6-1.8-8-.8z", "M12 6.3v13"],
  branch: ["M6 5.5v13", "M18 8.5c0 4.5-5 5-12 7", "M6 3.5a2 2 0 100 4 2 2 0 000-4z", "M6 16.5a2 2 0 100 4 2 2 0 000-4z", "M18 6.5a2 2 0 100 4 2 2 0 000-4z"],
  scale: ["M12 4v16", "M7.5 20h9", "M5 7.5h14", "M5 7.5L2.5 14a2.5 2.5 0 005 0z", "M19 7.5L16.5 14a2.5 2.5 0 005 0z"],
  pen: ["M4.5 19.5l1-4.2L16 4.8a2 2 0 012.8 2.8L8.3 18.1z", "M14 7l2.8 2.8"],
  person: ["M12 11.5a3.75 3.75 0 100-7.5 3.75 3.75 0 000 7.5z", "M4.5 20c.9-3.4 3.6-5 7.5-5s6.6 1.6 7.5 5"],
  bot: ["M6 8h12a2 2 0 012 2v7a2 2 0 01-2 2H6a2 2 0 01-2-2v-7a2 2 0 012-2z", "M12 8V4.5", "M9 13v1.5", "M15 13v1.5"],
  plug: ["M9 3.5V8", "M15 3.5V8", "M6 8h12v3a6 6 0 01-12 0z", "M12 17v3.5"],
  spark: ["M12 3.5l2.2 6.3 6.3 2.2-6.3 2.2L12 20.5l-2.2-6.3L3.5 12l6.3-2.2z"],
  gear: ["M12 15a3 3 0 100-6 3 3 0 000 6z", "M12 3.5v2.5", "M12 18v2.5", "M3.5 12H6", "M18 12h2.5", "M6 6l1.8 1.8", "M16.2 16.2L18 18", "M18 6l-1.8 1.8", "M7.8 16.2L6 18"],
  chat: ["M5.5 4.5h13A1.5 1.5 0 0120 6v9a1.5 1.5 0 01-1.5 1.5H10l-4.5 3.5v-3.5h0A1.5 1.5 0 014 15V6a1.5 1.5 0 011.5-1.5z"],
  help: ["M12 20.5a8.5 8.5 0 100-17 8.5 8.5 0 000 17z", "M9.6 9.6a2.5 2.5 0 114 2c-1 .6-1.6 1.1-1.6 2.2", "M12 16.6v.4"],
  alert: ["M12 4l8.5 15h-17z", "M12 10v4", "M12 16.8v.2"],
  panel: ["M5.5 4.5h13A1.5 1.5 0 0120 6v12a1.5 1.5 0 01-1.5 1.5h-13A1.5 1.5 0 014 18V6a1.5 1.5 0 011.5-1.5z", "M9.5 4.5v15"],
  logout: ["M9.5 4.5h-4A1.5 1.5 0 004 6v12a1.5 1.5 0 001.5 1.5h4", "M15.5 8l4 4-4 4", "M19.5 12H9.5"],
  bookmark: ["M7 4.5h10a1 1 0 011 1V20l-6-4-6 4V5.5a1 1 0 011-1z"],
  share: ["M12 15V4", "M8 7.5L12 4l4 3.5", "M8 11h-2.5A1.5 1.5 0 004 12.5v6A1.5 1.5 0 005.5 20h13a1.5 1.5 0 001.5-1.5v-6a1.5 1.5 0 00-1.5-1.5H16"],
  users: ["M9 11a3.5 3.5 0 100-7 3.5 3.5 0 000 7z", "M2.5 20c.8-3.2 3.3-4.8 6.5-4.8s5.7 1.6 6.5 4.8", "M16 4.3a3.5 3.5 0 010 6.4", "M18 15.5c1.8.6 3 2 3.5 4.5"],
  trash: ["M4.5 7h15", "M9.5 7V4.5h5V7", "M6.5 7l.8 12a1.5 1.5 0 001.5 1.4h6.4a1.5 1.5 0 001.5-1.4l.8-12", "M10 11v5.5", "M14 11v5.5"],
  "thumb-up": ["M3.5 11h4v9h-4z", "M7.5 11l3.2-6.2a1.8 1.8 0 013.3 1.2V9.5h4.6a2 2 0 011.95 2.4l-1.2 6.2a2 2 0 01-1.95 1.6H7.5"],
  "thumb-down": ["M3.5 13h4V4h-4z", "M7.5 13l3.2 6.2a1.8 1.8 0 003.3-1.2V14.5h4.6a2 2 0 001.95-2.4l-1.2-6.2a2 2 0 00-1.95-1.6H7.5"],
  folder: ["M4 6.5A1.5 1.5 0 015.5 5h4l2 2.5h7A1.5 1.5 0 0120 9v8.5a1.5 1.5 0 01-1.5 1.5h-13A1.5 1.5 0 014 17.5z"],
  paperclip: ["M19 11.5l-7 7a4.5 4.5 0 01-6.4-6.4l7.4-7.4a3 3 0 014.3 4.3l-7.4 7.4a1.5 1.5 0 01-2.1-2.1l6.7-6.7"],
  file: ["M7 3.5h6.5L18 8v11a1.5 1.5 0 01-1.5 1.5h-9A1.5 1.5 0 016 19V5A1.5 1.5 0 017 3.5z", "M13.5 3.5V8H18"],
  table: ["M5.5 5h13A1.5 1.5 0 0120 6.5v11a1.5 1.5 0 01-1.5 1.5h-13A1.5 1.5 0 014 17.5v-11A1.5 1.5 0 015.5 5z", "M4 10h16", "M10 10v9"],
  chart: ["M5 4.5v14.5h14.5", "M9 15v-4", "M13 15V8", "M17 15v-2.5"],
  list: ["M9 7h11", "M9 12h11", "M9 17h11", "M4.5 7h.01", "M4.5 12h.01", "M4.5 17h.01"],
  history: ["M4 12a8 8 0 108-8", "M4 4.5V9h4.5", "M12 8v4l3 2"],
  minus: ["M5 12h14"],
  "corner-down-right": ["M5 5v6a2 2 0 002 2h11", "M14 9l4 4-4 4"],
  // A conversation that splits in two (spec 0228: a branch or a new chat made from another). Not `branch`, which is the
  // ontology's knowledge branch.
  fork: ["M7 3.5a2 2 0 100 4 2 2 0 000-4z", "M17 3.5a2 2 0 100 4 2 2 0 000-4z", "M12 16.5a2 2 0 100 4 2 2 0 000-4z", "M7 7.5v1.5a3 3 0 003 3h4a3 3 0 003-3V7.5", "M12 12v4.5"],
} as const;

const FILL = {
  stop: ["M8.5 7h7a1.5 1.5 0 011.5 1.5v7a1.5 1.5 0 01-1.5 1.5h-7A1.5 1.5 0 017 15.5v-7A1.5 1.5 0 018.5 7z"],
  dot: ["M12 8.5a3.5 3.5 0 100 7 3.5 3.5 0 000-7z"],
  dots: ["M6 10.5a1.5 1.5 0 100 3 1.5 1.5 0 000-3z", "M12 10.5a1.5 1.5 0 100 3 1.5 1.5 0 000-3z", "M18 10.5a1.5 1.5 0 100 3 1.5 1.5 0 000-3z"],
} as const;

export type IconName = keyof typeof STROKE | keyof typeof FILL;

const cache = new Map<string, Path2D>();
function path(d: string): Path2D {
  let p = cache.get(d);
  if (!p) {
    p = new Path2D(d);
    cache.set(d, p);
  }
  return p;
}

export function Icon(props: { name: IconName; size?: number; tone?: Tone }) {
  const size = () => props.size ?? 16;
  return (
    <Canvas
      accessibilityElementsHidden
      style={{ width: size(), height: size() }}
      draw={(cx) => {
        const s = size() / 24;
        cx.scale(s, s);
        const color = token(props.tone ?? "text-2");
        const name = props.name;
        const fill = (FILL as Record<string, readonly string[]>)[name];
        if (fill) {
          cx.fillStyle = color;
          for (const d of fill) cx.fill(path(d));
          return;
        }
        cx.strokeStyle = color;
        cx.lineWidth = 1.5 / s;
        cx.lineCap = "round";
        cx.lineJoin = "round";
        for (const d of (STROKE as Record<string, readonly string[]>)[name] ?? []) cx.stroke(path(d));
      }}
    />
  );
}
