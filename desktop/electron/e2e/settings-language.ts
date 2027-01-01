export function readSettingsLines(view: HTMLElement): string[] {
  return view.innerText.split("\n").map(text => text.trim());
}
