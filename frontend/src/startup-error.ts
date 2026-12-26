const PANEL = "boot-error";

/** Render the shell that replaces the app when startup data cannot be parsed.
 *  The reload action uses a listener because `script-src 'self'` blocks inline
 *  handlers. */
export function renderStartupError(root: HTMLElement, message: string, reload: () => void): void {
  const panel = document.createElement("div");
  panel.className = PANEL;

  const heading = document.createElement("strong");
  heading.textContent = "X-wing couldn’t start";

  const detail = document.createElement("span");
  detail.textContent = message;

  const button = document.createElement("button");
  button.type = "button";
  button.textContent = "Reload";
  button.addEventListener("click", reload);

  panel.append(heading, detail, button);
  root.replaceChildren(panel);
}
