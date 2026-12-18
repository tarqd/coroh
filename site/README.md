# coroh website

From `site/` with Node.js 24 and Python 3, run `npm ci` and `npm run dev`. Open
<http://127.0.0.1:8080/> or <http://127.0.0.1:8080/docs/>. Restart after edits.
`npm run build` generates the static site in `dist/`. Edit the guides in
`docs/` and register new routes in `build.mjs`. Fonts and the xterm.js
terminal renderer are bundled locally.

## Replace the demo

The included `demo.cast` is a scripted illustration of a host session.
Record an asciicast v2 or v3 in a clean project with synthetic data. For
example, with asciinema 3 run the following from the project you want to
show, then invite a guest and end Claude Code when you're finished.

    asciinema rec --command 'coroh host' /tmp/session.cast

Review the raw file before committing anything. The host's local screen
can contain invitations, codes, prompts and private output even if a guest
cannot see them. Redact sensitive material from the source itself.
The build drops input events and metadata, but output includes anything
echoed to the terminal, including frames before the selected start.

Replace `site/demo.cast` with the reviewed recording. Aim for about 80
columns and a short terminal so the text is readable on smaller screens.
Edit `site/demo.json` to set the pacing, for example

    { "start": 4, "end": 36, "idle": 1.5, "speed": 1.2 }

Start and optional end are in seconds on the original timeline. Earlier
output is applied immediately to reconstruct the opening screen. Gaps
between visible events are capped at idle seconds before speed is applied.
The player holds the last frame briefly. Run `npm test` and preview the
result, including the opening frame, before publishing.

## Cloudflare Workers

This is an assets-only Worker. The name, custom domain and 404 handling
are in `cloudflare.config.ts`. The CLI takes the generated directory as
an argument. Check the deployment without uploading anything with
`npm run deploy -- --dry-run`.

To publish from GitHub, set the Actions secrets `CLOUDFLARE_ACCOUNT_ID`
and `CLOUDFLARE_API_TOKEN` with access to deploy Workers and configure
the custom domain in the tarq.space zone. Run **Website** on **main**
with **Publish to coroh.tarq.space** checked. Pull requests only test
and dry-run the site. To deploy locally, authenticate using
`npx cf auth login` and run `npm run deploy`.

## Brand kit

Open `/brand/` for the logo exports, terminal mode preview, and color
reference. The build packages `dist/brand/coroh-brand-kit.zip` for use
offline. Edit the mark in `public/logo.svg` on its 17 × 14 grid and the
palette in `brand/kit.mjs`. The lowercase wordmark in `brand/wordmark.path`
is outlined Space Grotesk Bold. The web bundle includes the font licenses.

Keep the room color in sync with `CHIP_COROH` in
`../crates/coroh-tui/src/lib.rs` and the truecolor sequences in the
scripted cast. The terminal themes are optional. The application sets
its room color directly.
