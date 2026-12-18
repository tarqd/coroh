import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { blocks, colors } from "./kit.mjs";

test("the room controls and pixel mark share the website lavender", () => {
  const components = colors.lavender
    .slice(1)
    .match(/../g)
    .map((v) => parseInt(v, 16));
  const tui = readFileSync("../crates/coroh-tui/src/lib.rs", "utf8");
  assert.ok(
    tui.includes(
      "CHIP_COROH: Color = Color::Rgb(" + components.join(", ") + ")",
    ),
  );
  assert.ok(readFileSync("public/logo.svg", "utf8").includes(colors.lavender));
});
test("the terminal mark fits a 17 by 7 cell grid", () => {
  const lines = blocks.split("\n");
  assert.equal(lines.length, 7);
  for (const line of lines) assert.match(line, /^[ ▀▄█]{17}$/);
  assert.match(lines[3], /^████  █████  ████$/);
});
