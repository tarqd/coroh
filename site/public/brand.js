const buttons = document.querySelectorAll(".modes button");
const modes = [
  ["coroh", "lavender", "chat with the room"],
  ["claude", "orange", "ask Claude"],
  ["host", "mist", "watching the host’s prompt box"],
];
buttons.forEach((button, i) => {
  button.onclick = () => {
    const [label, color, action] = modes[i];
    buttons.forEach((b) =>
      b.setAttribute("aria-pressed", String(button === b)),
    );
    document
      .querySelector(".session")
      .style.setProperty("--mode", "var(--coroh-" + color + ")");
    document.querySelector(".status strong").textContent = label + " ^]";
    document.querySelector("#draft strong").hidden = i === 2;
    document.querySelector("#draft span").textContent = action;
  };
});

const feedback = document.querySelector(".copy-feedback");
let timer;
for (const swatch of document.querySelectorAll("[data-color]")) {
  swatch.onclick = async () => {
    const value = swatch.dataset.color.toUpperCase();
    try {
      await navigator.clipboard.writeText(value);
      feedback.textContent = "Copied " + value;
    } catch {
      feedback.textContent = value;
      window.getSelection().selectAllChildren(feedback);
    }
    clearTimeout(timer);
    timer = setTimeout(() => (feedback.textContent = ""), 2200);
  };
}
