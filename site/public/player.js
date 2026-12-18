import { Terminal } from "./xterm.mjs";

const player = document.querySelector("#demo");
const screen = document.querySelector("#screen");
const stage = document.querySelector("#stage");
const play = document.querySelector("#play");
const seek = document.querySelector("#seek");
const speed = document.querySelector("#speed");
const watch = document.querySelector("#watch");
const expand = document.querySelector("#expand");
const format = (t) =>
  Math.floor(t / 60) + ":" + String(Math.floor(t % 60)).padStart(2, "0");

async function init() {
  const [cast] = await Promise.all([
    fetch("/demo.json").then((r) => r.json()),
    document.fonts.load("16px JetBrains"),
  ]);
  const { cols, rows, frames, duration } = cast;
  const palette = getComputedStyle(document.documentElement);
  const color = (name) => palette.getPropertyValue("--coroh-" + name).trim();
  const term = new Terminal({
    cols,
    rows,
    fontFamily: "JetBrains, monospace",
    fontSize: 16,
    lineHeight: 1.15,
    disableStdin: true,
    scrollback: 0,
    allowTransparency: false,
    theme: {
      background: color("terminal"),
      foreground: "#edeaf7",
      black: color("terminal"),
      brightBlack: "#9996ae",
      green: color("mint"),
      magenta: color("lavender"),
      cyan: color("sky"),
      yellow: color("gold"),
      white: "#eeeaff",
    },
  });
  term.open(screen);
  function fit() {
    const width = screen.querySelector(".xterm-screen").offsetWidth;
    const height = screen.querySelector(".xterm-screen").offsetHeight;
    const expanded = player.matches(":fullscreen, .expanded");
    const space = innerHeight - (innerHeight <= 480 ? 56 : 150);
    const scale = Math.min(
      stage.clientWidth / width,
      expanded ? Math.max(1, space) / height : Infinity,
    );
    screen.style.marginLeft =
      Math.max(0, (stage.clientWidth - width * scale) / 2) + "px";
    screen.style.transform = "scale(" + scale + ")";
    stage.style.height = height * scale + "px";
  }
  new ResizeObserver(fit).observe(stage);
  window.addEventListener("resize", fit);
  fit();
  seek.max = duration;
  document.querySelector("#total").textContent = format(duration);
  let time = 0,
    index = 0,
    playing = false,
    last = 0,
    request;
  // xterm parses writes asynchronously. Finish each batch before a resize
  // or reset, and coalesce seeks while a previous batch is still rendering.
  let writing = false,
    rewind = false;
  function render() {
    if (writing) return;
    if (rewind) {
      term.reset();
      term.resize(cols, rows);
      fit();
      index = 0;
      rewind = false;
    }
    let data = "";
    while (index < frames.length && frames[index][0] <= time) {
      if (frames[index][1] === "r" && data) break;
      const [, type, value] = frames[index++];
      if (type === "o") data += value;
      else {
        term.resize(...value.split("x").map(Number));
        fit();
      }
    }
    if (data) {
      writing = true;
      term.write(data, () => {
        writing = false;
        render();
      });
    }
  }
  function draw(t) {
    if (t < time) rewind = true;
    time = Math.min(duration, t);
    render();
    seek.value = time;
    seek.style.setProperty("--progress", (time / duration) * 100 + "%");
    document.querySelector("#time").textContent = format(time);
    if (time === duration) setPlaying(false);
  }
  function tick(now) {
    draw(time + (Math.max(0, now - last) * Number(speed.value)) / 1000);
    last = now;
    if (playing) request = requestAnimationFrame(tick);
  }
  function setPlaying(state) {
    cancelAnimationFrame(request);
    playing = state;
    if (playing) {
      if (time >= duration) draw(0);
      last = performance.now();
      request = requestAnimationFrame(tick);
    }
    play.setAttribute("aria-label", playing ? "Pause" : "Play");
    player.classList.toggle("playing", playing);
  }
  play.onclick = () => setPlaying(!playing);
  stage.onclick = () => setPlaying(!playing);
  seek.oninput = () => draw(Number(seek.value));
  watch.onclick = () => {
    player.scrollIntoView({
      block: "center",
      behavior: matchMedia("(prefers-reduced-motion: reduce)").matches
        ? "instant"
        : "smooth",
    });
    play.focus({ preventScroll: true });
    setPlaying(true);
  };
  expand.onclick = async () => {
    if (document.fullscreenElement) await document.exitFullscreen();
    else if (document.fullscreenEnabled) await player.requestFullscreen();
    else player.classList.toggle("expanded");
    fit();
  };
  document.addEventListener("fullscreenchange", fit);
  draw(0);
}
init().catch((error) => {
  console.error(error);
  stage.textContent = "Demo unavailable. See the getting started guide below.";
});
