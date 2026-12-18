import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { Resvg } from "@resvg/resvg-js";
import { zipSync } from "fflate";

export const colors = {
  lavender: "#b99aff",
  midnight: "#0b0a15",
  snow: "#faf9ff",
  mist: "#bbb8cd",
  terminal: "#0e0e16",
  orange: "#d7875f",
  mint: "#6ee7ae",
  rose: "#ff8595",
  gold: "#ffda85",
  sky: "#7acbff",
};
const c = colors;
const normal = [
  c.terminal,
  c.rose,
  c.mint,
  c.gold,
  "#91afff",
  c.lavender,
  c.sky,
  c.mist,
];
const bright = [
  "#9996ae",
  "#ffa7b0",
  "#9bf6ce",
  "#ffe9ad",
  "#b1c5ff",
  "#d6bfff",
  "#aae7ff",
  c.snow,
];
const keys = [
  "black",
  "red",
  "green",
  "yellow",
  "blue",
  "magenta",
  "cyan",
  "white",
];
const rgb = (hex) =>
  hex
    .slice(1)
    .match(/../g)
    .map((v) => parseInt(v, 16))
    .join(";");
const read = (file) => readFileSync(file, "utf8").trim();
const mark = read("public/logo.svg");
const paths = mark.slice(mark.indexOf("<path"), mark.indexOf("</svg>"));
// Space Grotesk 700 outlines, 1000 units/em with -0.05em tracking.
const word = read("brand/wordmark.path");
const svg = (box, art) =>
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${box}" role="img" aria-label="coroh">${art}</svg>`;

// Each Unicode block represents the top and bottom pixels of one cell.
const { pixels } = new Resvg(mark).render();
const filled = (x, y) => pixels[(17 * y + x) * 4 + 3] > 127;
export const blocks = Array.from({ length: 7 }, (_, y) =>
  Array.from(
    { length: 17 },
    (_, x) =>
      " ▀▄█"[Number(filled(x, y * 2)) + 2 * Number(filled(x, y * 2 + 1))],
  ).join(""),
).join("\n");

export function buildKit() {
  const files = {};
  const add = (name, data) => {
    files[name] = Buffer.from(data);
  };
  const artwork = (name, source, width) => {
    add("logos/" + name + ".svg", source);
    add(
      "logos/" + name + ".png",
      new Resvg(source, { fitTo: { mode: "width", value: width } })
        .render()
        .asPng(),
    );
  };
  for (const [variant, fill, text] of [
    ["dark", c.lavender, c.snow],
    ["light", "#6940bd", c.midnight],
    ["ink", c.midnight, c.midnight],
    ["white", "#ffffff", "#ffffff"],
  ]) {
    const symbol = `<g fill="${fill}">${paths}</g>`;
    artwork("mark-" + variant, svg("0 0 17 14", symbol), 544);
    artwork(
      "logo-" + variant,
      svg(
        "0 0 4000 912",
        `<g transform="scale(64)">${symbol}</g><path fill="${text}" transform="translate(1400 82)" d="${word}"/>`,
      ),
      2000,
    );
  }
  artwork(
    "avatar",
    svg(
      "0 0 32 32",
      `<rect width="32" height="32" fill="${c.midnight}"/><g fill="${c.lavender}" transform="translate(7.5 9)">${paths}</g>`,
    ),
    1024,
  );
  add("README.md", read("brand/guide.md") + "\n");
  const vars = Object.entries(c)
    .map(([key, value]) => `  --coroh-${key}: ${value};`)
    .join("\n");
  const css = `:root {\n${vars}\n}\n`;
  const webCss = css + read("brand/fonts.css") + "\n";
  writeFileSync("dist/palette.css", webCss);
  add("web/palette.json", JSON.stringify(c, null, 2) + "\n");
  add("web/coroh.css", webCss.replaceAll("url(/", "url(./"));
  for (const file of [
    "inter-latin-wght-normal",
    "space-grotesk-latin-wght-normal",
    "jetbrains-mono-latin-400-normal",
  ]) {
    for (const ext of [".woff2", ".txt"])
      add("web/" + file + ext, readFileSync("dist/" + file + ext));
  }
  add("terminal/mark.txt", blocks + "\n");
  const reset = "\x1b[0m";
  const lavender = rgb(c.lavender);
  const mode = (label, bg) => `\x1b[30;${bg}m ${label} ^] ${reset}`;
  add(
    "terminal/coroh.ans",
    `\x1b[38;2;${lavender}m${blocks}\n\ncoroh${reset}   Multiplayer for Claude Code\n\n${mode("coroh", "48;2;" + lavender)}  ${mode("claude", "48;5;173")}  ${mode("host", "47")}\n`,
  );
  add(
    "terminal/kitty.conf",
    `background ${c.terminal}\nforeground ${c.snow}\ncursor ${c.lavender}\n` +
      [...normal, ...bright].map((color, i) => `color${i} ${color}\n`).join(""),
  );
  const table = (name, values) =>
    `[colors.${name}]\n` +
    values.map((value, i) => `${keys[i]} = "${value}"\n`).join("");
  add(
    "terminal/alacritty.toml",
    `[colors.primary]\nbackground = "${c.terminal}"\nforeground = "${c.snow}"\n[colors.cursor]\ntext = "CellBackground"\ncursor = "${c.lavender}"\n` +
      table("normal", normal) +
      table("bright", bright),
  );
  for (const dir of ["logos", "terminal", "web"])
    mkdirSync("dist/brand/" + dir, { recursive: true });
  for (const [name, data] of Object.entries(files))
    writeFileSync("dist/brand/" + name, data);
  writeFileSync(
    "dist/brand/coroh-brand-kit.zip",
    zipSync(files, { mtime: new Date(2025, 0, 1) }),
  );
}
