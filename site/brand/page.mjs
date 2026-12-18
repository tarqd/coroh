import { blocks, colors } from "./kit.mjs";

const download =
  '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"><path d="M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4"/></svg>';
const file = (path, label) =>
  `<a download href="/brand/${path}">${label} ${download}</a>`;
const logos = [
  ["logo-dark", "Primary logo"],
  ["mark-ink", "Pixel mark"],
  ["logo-light", "Light background"],
]
  .map(
    ([
      name,
      label,
    ]) => `<figure><div class="art ${name}"><img src="/brand/logos/${name}.svg" alt="${label}"></div>
<figcaption>${label} ${file("logos/" + name + ".svg", "SVG")} ${file("logos/" + name + ".png", "PNG")}</figcaption></figure>`,
  )
  .join("");
const swatches = Object.entries(colors)
  .map(
    ([name, color]) =>
      `<button data-color="${color}" aria-label="Copy ${name} ${color}"><span style="background:${color}"></span>${name}<small>${color}</small></button>`,
  )
  .join("");

export const kitPage = `
<div class="kit">
<section class="kit-intro">
<div><h1>Brand kit</h1>
<p>Logos, colors, and type for coroh, from the website to the terminal.</p>
<a class="primary" href="/brand/coroh-brand-kit.zip" download>${download} Download kit <span>ZIP</span></a></div>
<div class="kit-mascot" aria-hidden="true"><img src="/logo.svg" alt=""></div>
</section>
<section>
<h2>Logo</h2>
<p>Keep coroh lowercase. Give the mark a quarter of its width in clear space on every side.</p>
<div class="logo-grid">${logos}</div>
</section>
<section>
<h2>Terminal</h2>
<p>Switch modes to see where Enter sends your message. The label stays visible in every mode.</p>
<div class="terminal-grid">
<div class="terminal-specimen">
<div class="modes" role="group" aria-label="Guest input mode">
<button aria-pressed="true">Room</button><button aria-pressed="false">Claude</button><button aria-pressed="false">Watch</button>
</div>
<div class="session" aria-live="polite">
<div><b>maya</b> &nbsp; Let’s try a shorter query.</div>
<div id="draft"><strong>❯</strong> <span>chat with the room</span></div>
<div class="status"><strong>coroh ^]</strong> with maya, sam</div>
</div></div>
<figure><div class="art tty"><samp aria-label="coroh pixel mark">${blocks}</samp></div><figcaption>Terminal mark ${file("terminal/mark.txt", "TXT")} ${file("terminal/coroh.ans", "ANSI")}</figcaption></figure>
</div>
<div class="theme-links">Optional terminal themes ${file("terminal/kitty.conf", "Kitty")} ${file("terminal/alacritty.toml", "Alacritty")}</div>
</section>
<section>
<h2>Color</h2>
<p>Use lavender for the room and orange for Claude. Select a swatch to copy its hex value.</p>
<div class="swatches">${swatches}</div>
<div role="status" class="copy-feedback"></div>
<div class="theme-links">Website palette ${file("web/coroh.css", "CSS")} ${file("web/palette.json", "JSON")}</div>
</section>
<section>
<h2>Typography</h2>
<p>The kit includes Latin web fonts and their licenses. The terminal uses your own monospace font.</p>
<div class="specimen"><span>Space Grotesk · Bold</span><h3>Multiplayer for Claude Code</h3></div>
<div class="specimen"><span>Inter · Regular</span><div>Share a live terminal with your team.</div></div>
<div class="specimen"><span>JetBrains Mono · Regular</span><samp>coroh host --summon approve</samp></div>
</section>
</div>
<script defer src="/brand.js"></script>`;
