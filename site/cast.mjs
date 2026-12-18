// asciicast v2 uses absolute timestamps. v3 uses delays between events.
// Preserve terminal state (including the pre-roll) when trimming the start.
export function editCast(
  input,
  { start = 0, end = Infinity, idle = 2.5, speed = 1 } = {},
) {
  const [header, ...events] = input
    .trim()
    .split(/\r?\n/)
    .map((line) => JSON.parse(line));
  const { version } = header;
  const { cols = header.width, rows = header.height } = header.term ?? {};
  if (
    ![2, 3].includes(version) ||
    ![cols, rows].every((n) => Number.isInteger(n) && n > 0)
  )
    throw Error("Expected asciicast v2 or v3 with terminal dimensions");
  if (!(speed > 0 && idle > 0 && start >= 0 && end > start))
    throw Error("Invalid edit settings");
  const frames = [];
  let source = 0,
    previous = start,
    time = 0;
  for (const [timestamp, type, data] of events) {
    const next = version === 3 ? source + timestamp : timestamp;
    if (!Number.isFinite(next) || next < source)
      throw Error("Invalid cast timestamp");
    source = next;
    if (source > end) break;
    if (type !== "o" && type !== "r") continue;
    time += Math.min(idle, Math.max(0, source - previous)) / speed;
    previous = Math.max(start, source);
    frames.push([time, type, data]);
  }
  if (!frames.length) throw Error("Empty demo");
  return { cols, rows, frames, duration: Math.ceil(time + 1.5) };
}
