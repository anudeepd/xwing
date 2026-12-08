import { createRequire } from "node:module";

const require = createRequire(new URL("./scripts/package.json", import.meta.url));
const js = require("@eslint/js");
const globals = require("globals");
const reactHooks = require("eslint-plugin-react-hooks");
const tseslint = require("typescript-eslint");
const { defineConfig, globalIgnores } = require("eslint/config");

const browserSource = ["frontend/src/**/*.{js,ts,tsx}"];
const testSource = ["scripts/tests/**/*.{js,ts,tsx}", "scripts/e2e/**/*.ts"];
const nodeSource = ["eslint.config.mjs", "scripts/*.mjs", "scripts/*.ts"];
const typescriptSource = [
  "frontend/src/**/*.{ts,tsx}",
  "scripts/tests/**/*.{ts,tsx}",
  "scripts/e2e/**/*.ts",
  "scripts/*.ts",
];

export default defineConfig([
  globalIgnores([
    "scripts/node_modules",
    "scripts/playwright-report",
    "scripts/test-results",
    "assets/static",
  ]),
  {
    files: [...browserSource, ...testSource, ...nodeSource],
    extends: [js.configs.recommended],
    languageOptions: {
      ecmaVersion: "latest",
      sourceType: "module",
      globals: {
        ...globals.browser,
        ...globals.node,
      },
    },
  },
  {
    files: typescriptSource,
    extends: [tseslint.configs.recommended],
    rules: {
      "@typescript-eslint/no-unused-vars": [
        "error",
        { argsIgnorePattern: "^_", varsIgnorePattern: "^_" },
      ],
    },
  },
  {
    files: ["frontend/src/**/*.tsx"],
    plugins: {
      "react-hooks": reactHooks,
    },
    rules: {
      "react-hooks/rules-of-hooks": "error",
    },
  },
]);
