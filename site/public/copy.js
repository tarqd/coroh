for (const button of document.querySelectorAll("pre button")) {
  const icon = button.innerHTML;
  button.onclick = async () => {
    const code = button.previousElementSibling;
    try {
      await navigator.clipboard.writeText(code.textContent.trimEnd());
      button.textContent = "✓";
    } catch {
      window.getSelection().selectAllChildren(code);
      button.textContent = "!";
    }
    setTimeout(() => (button.innerHTML = icon), 1500);
  };
}
