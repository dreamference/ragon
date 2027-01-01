export function readSettingsLines(view: HTMLElement): string[] {
  // The launcher prints the status blocks independently of the desktop language.
  const output = [...view.querySelectorAll<HTMLElement>("pre.status-text")];
  const styles = output.map(block => block.getAttribute("style"));
  try {
    output.forEach(block => block.style.setProperty("display", "none", "important"));
    return view.innerText.split("\n").map(text => text.trim());
  } finally {
    output.forEach((block, index) => {
      const style = styles[index];
      if (style === null) block.removeAttribute("style");
      else block.setAttribute("style", style);
    });
  }
}
