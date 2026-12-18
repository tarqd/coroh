import { buildKit } from "./brand/kit.mjs";
import { kitPage } from "./brand/page.mjs";
import {
  cpSync,
  readFileSync,
  writeFileSync,
  mkdirSync,
  rmSync,
} from "node:fs";
import { marked } from "marked";
import { panorama } from "./landscape.mjs";
import { editCast } from "./cast.mjs";

const read = (name) => readFileSync(name, "utf8");
const write = (name, data) => writeFileSync("dist/" + name, data);
rmSync("dist", { force: true, recursive: true });
cpSync("public", "dist", { recursive: true });
for (const [pkg, file] of [
  ["@fontsource-variable/inter", "inter-latin-wght-normal"],
  ["@fontsource-variable/space-grotesk", "space-grotesk-latin-wght-normal"],
  ["@fontsource/jetbrains-mono", "jetbrains-mono-latin-400-normal"],
]) {
  cpSync(
    "node_modules/" + pkg + "/files/" + file + ".woff2",
    "dist/" + file + ".woff2",
  );
  cpSync("node_modules/" + pkg + "/LICENSE", "dist/" + file + ".txt");
}
for (const file of ["lib/xterm.mjs", "css/xterm.css", "LICENSE"]) {
  cpSync(
    "node_modules/@xterm/xterm/" + file,
    "dist/" + (file === "LICENSE" ? "xterm-license.txt" : file.split("/")[1]),
  );
}
write("valley.png", panorama());
write(
  "demo.json",
  JSON.stringify(editCast(read("demo.cast"), JSON.parse(read("demo.json")))),
);

const repo = "https://github.com/tarqd/coroh";
const icons = {
  book: '<path d="M12 6c-3-2-6-2-10-2v15c4 0 7 0 10 2 3-2 6-2 10-2V4c-4 0-7 0-10 2v15"/>',
  github:
    '<path fill="currentColor" stroke="none" d="M12 .7a11.6 11.6 0 0 0-3.67 22.6c.58.1.79-.25.79-.56v-2.17c-3.23.7-3.91-1.37-3.91-1.37-.53-1.35-1.29-1.71-1.29-1.71-1.05-.72.08-.7.08-.7 1.17.08 1.78 1.19 1.78 1.19 1.04 1.78 2.72 1.27 3.39.97.1-.75.41-1.27.74-1.56-2.58-.3-5.29-1.29-5.29-5.74 0-1.27.46-2.31 1.2-3.12-.12-.29-.51-1.47.12-3.07 0 0 .98-.32 3.2 1.19a11 11 0 0 1 5.82 0c2.22-1.51 3.19-1.19 3.19-1.19.64 1.6.24 2.78.12 3.07.75.81 1.2 1.85 1.2 3.12 0 4.46-2.72 5.44-5.31 5.73.42.36.79 1.07.79 2.16v3.2c0 .31.21.67.8.56A11.6 11.6 0 0 0 12 .7Z"/>',
  external: '<path d="M5 19 19 5M6 5h13v13"/>',
  arrow: '<path d="M4 12h16m-7-7 7 7-7 7"/>',
  terminal: '<path d="m4 6 6 6-6 6m9 0h7"/>',
  play: '<path d="M6 4 20 12 6 20Z" fill="currentColor"/>',
  pause: '<path stroke-width="4" d="M7 5v14M17 5v14"/>',
  expand: '<path d="M4 9V4h5m6 0h5v5m0 6v5h-5m-6 0H4v-5"/>',
  copy: '<rect x="8" y="8" width="12" height="13" rx="2"/><path d="M15 5V3H3v13h2"/>',
  chat: '<path d="M3 4h18v13H9l-6 4zM8 9h8m-8 4h4"/>',
  shield: '<path d="m12 2 9 4v6q-1 7-9 10-8-3-9-10V6zM8 12l3 3 5-6"/>',
};
const icon = (name) =>
  `<svg class="${name}" aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linejoin="round" stroke-linecap="round">${icons[name]}</svg>`;
const logo =
  '<a class="brand" href="/"><img width="37" height="32" src="/logo.svg" alt="">coroh</a>';
function page(title, body, home = false) {
  return `<!doctype html>
<html lang="en"><head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>${title}</title>
<meta name="description" content="Share a live Claude Code session with your team over a peer-to-peer connection. Watch the terminal, chat, and prompt Claude together with coroh.">
<link rel="icon" href="/logo.svg"><link rel="stylesheet" href="/palette.css"><link rel="stylesheet" href="/style.css">
${body === kitPage ? '<link rel="stylesheet" href="/brand.css">' : ""}
${home ? '<link rel="stylesheet" href="/xterm.css"><script type="module" src="/player.js"></script>' : ""}
<script defer src="/copy.js"></script></head>
<body class="${home ? "home" : "docs"}">
<header>${logo}<nav><a class="how" href="/#how">How it works</a>
<a href="/docs/">${icon("book")}Docs</a>
<a class="git" href="${repo}">${icon("github")}GitHub${icon("external")}</a></nav></header>
<main>${body}</main>
<footer>${logo}<a href="/brand/">Brand kit</a><a href="/docs/">Docs</a><a href="${repo}">GitHub ${icon("external")}</a></footer>
</body></html>`;
}

const demo = `<section id="demo" aria-label="Scripted coroh session demo">
<div class="titlebar"><i></i><i></i><i></i><span>${icon("terminal")}coroh host</span></div>
<div class="viewport"><div id="stage"><div id="screen"></div></div></div>
<div class="controls">
<button id="play" aria-label="Play">${icon("play")}${icon("pause")}</button>
<span><span id="time">0:00</span> / <span id="total"></span></span>
<input type="range" min="0" value="0" step=".1" id="seek" aria-label="Playback position in seconds">
<select id="speed" aria-label="Playback speed">${[0.5, 1, 1.5, 2].map((n) => `<option value="${n}" ${n === 1 ? "selected" : ""}>${n}×</option>`).join("")}</select>
<button id="expand" aria-label="Toggle fullscreen">${icon("expand")}</button>
</div></section>`;
const home = `<div class="scene" aria-hidden="true"></div>
<section class="hero">
<h1>Multiplayer for <span>Claude Code</span></h1>
<p>Share a live terminal, chat with teammates, and prompt Claude together. Peer-to-peer, right from your shell.</p>
<div class="actions"><a class="primary" href="/docs/">Get started ${icon("arrow")}</a>
<button id="watch">${icon("play")} Watch demo</button></div>
</section>
${demo}
<section id="how"><h2>How it works</h2>
<div class="steps">
<section>${icon("terminal")}<h3>Host a session</h3><p>Run <code>coroh host</code> in your project. Claude Code runs on your machine, and you keep control of the keyboard.</p><a href="/docs/hosting/">Host a room ${icon("arrow")}</a></section>
<section>${icon("shield")}<h3>Invite teammates</h3><p>Send a ticket to your teammates. They join with <code>coroh join</code> and see your terminal in real time once you admit them.</p><a href="/docs/joining/">Join a room ${icon("arrow")}</a></section>
<section>${icon("chat")}<h3>Talk to Claude together</h3><p>Chat stays between people. Guests can use <code>@claude</code> to send a prompt, and you decide which prompts go through.</p><a href="/docs/chat/">Manage prompts ${icon("arrow")}</a></section>
</div></section>`;
write("index.html", page("coroh — Multiplayer for Claude Code", home, true));

const pages = [
  ["", "Getting started"],
  ["hosting", "Hosting a session"],
  ["joining", "Joining a session"],
  ["chat", "Chat and prompts"],
  ["identity", "Identities and rooms"],
  ["reference", "Command reference"],
];
const url = (slug) => "/docs/" + (slug ? slug + "/" : "");
for (const [i, [slug, title]] of pages.entries()) {
  const next = pages[i + 1];
  const body = marked
    .parse(read("docs/" + (slug || "index") + ".md"))
    .replaceAll(
      "</code></pre>",
      `</code><button aria-label="Copy command">${icon("copy")}</button></pre>`,
    );
  const html = `<div class="layout"><aside><strong>Documentation</strong>${pages.map(([id, label]) => `<a href="${url(id)}" ${slug === id ? 'aria-current="page"' : ""}>${label}</a>`).join("")}</aside>
  <article><h1>${title}</h1>${body}
  ${next ? `<a class="next" href="${url(next[0])}">${next[1]} ${icon("arrow")}</a>` : ""}</article></div>`;
  mkdirSync("dist" + url(slug), { recursive: true });
  write(url(slug) + "index.html", page(title + " · coroh docs", html));
}
write(
  "404.html",
  page(
    "Page not found · coroh",
    '<article><h1>Page not found</h1><a href="/docs/">Browse the docs</a></article>',
  ),
);

buildKit();
write("brand/index.html", page("Brand kit · coroh", kitPage));
