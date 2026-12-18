import test from "node:test";
import assert from "node:assert/strict";
import { editCast } from "./cast.mjs";

test("cuts idle time, scales speed, preserves pre-roll and excludes input", () => {
  const cast = editCast(
    `{"version":2,"width":80,"height":24}
[0,"o","prompt"]
[1,"i","private"]
[10,"o","one"]
[11,"o","two"]
[12,"o","cut"]`,
    { start: 2, end: 11, idle: 4, speed: 2 },
  );
  assert.deepEqual(cast.frames, [
    [0, "o", "prompt"],
    [2, "o", "one"],
    [2.5, "o", "two"],
  ]);
});
test("v3 accumulates delays including skipped events", () => {
  const cast = editCast(`{"version":3,"term":{"cols":80,"rows":24}}
[0.1,"o","hello"]
[0.4,"m","chapter"]
[0.5,"r","100x40"]`);
  assert.deepEqual(cast.frames, [
    [0.1, "o", "hello"],
    [1, "r", "100x40"],
  ]);
});
