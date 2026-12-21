import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "bun:test";

const templates = [
  { name: "login", file: "../assets/templates/login.html" },
  { name: "error", file: "../assets/templates/error.html" },
];

function themeScript(file) {
  const html = readFileSync(file, "utf8");
  const scripts = [...html.matchAll(/<script\b[^>]*>([\s\S]*?)<\/script>/g)].map(
    (match) => match[1],
  );
  const script = scripts.find((code) => code.includes("applyThemePreference"));
  if (!script) throw new Error(`Theme script not found in ${file}`);
  return script.replace(/\{\{\s*'true'\s+if\s+error\s+else\s+'false'\s*\}\}/g, "false");
}

function setupTemplate(storageValue) {
  document.head.innerHTML = '<meta name="theme-color" content="">';
  document.body.innerHTML = `
    <form id="login-form">
      <input id="username" />
      <input id="password" type="password" />
      <button id="password-toggle" type="button"></button>
    </form>
    <button id="theme-toggle" type="button"></button>
  `;
  document.documentElement.removeAttribute("data-theme-mode");
  document.documentElement.removeAttribute("data-mantine-color-scheme");
  Object.defineProperty(window, "localStorage", {
    configurable: true,
    value: {
      getItem: () => storageValue,
      setItem: () => {
        throw new Error("storage denied");
      },
    },
  });
  const media = {
    matches: false,
    listeners: [],
    addEventListener(type, listener) {
      if (type === "change") media.listeners.push(listener);
    },
    removeEventListener() {},
  };
  window.matchMedia = vi.fn(() => media);
  return { media };
}

const originalStorage = Object.getOwnPropertyDescriptor(window, "localStorage");

afterEach(() => {
  if (originalStorage) Object.defineProperty(window, "localStorage", originalStorage);
  document.head.innerHTML = "";
  document.body.innerHTML = "";
  vi.restoreAllMocks();
});

describe.each(templates)("$name template theme preference", ({ file }) => {
  it("cycles from retained state even when persistence fails", () => {
    setupTemplate("light");
    new Function("window", "document", themeScript(file))(window, document);

    const button = document.getElementById("theme-toggle");
    expect(document.documentElement.getAttribute("data-theme-mode")).toBe("light");
    button.click();
    expect(document.documentElement.getAttribute("data-theme-mode")).toBe("dark");
    button.click();
    expect(document.documentElement.getAttribute("data-theme-mode")).toBe("auto");
    button.click();
    expect(document.documentElement.getAttribute("data-theme-mode")).toBe("light");
  });

  it("keeps an explicit preference authoritative on system scheme changes", () => {
    const { media } = setupTemplate(null);
    new Function("window", "document", themeScript(file))(window, document);

    const button = document.getElementById("theme-toggle");
    button.click();
    expect(document.documentElement.getAttribute("data-theme-mode")).toBe("light");
    button.click();
    expect(document.documentElement.getAttribute("data-theme-mode")).toBe("dark");

    media.listeners.forEach((listener) => listener());
    expect(document.documentElement.getAttribute("data-theme-mode")).toBe("dark");
    expect(document.documentElement.getAttribute("data-mantine-color-scheme")).toBe("dark");
  });
});
