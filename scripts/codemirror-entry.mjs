// CodeMirror 6 browser entry bundled as window.CM for the editor page.
import { EditorView, basicSetup } from "codemirror";
import { EditorState } from "@codemirror/state";
import { keymap as cmKeymap } from "@codemirror/view";
import { HighlightStyle, StreamLanguage, syntaxHighlighting } from "@codemirror/language";
import { tags as cmTags } from "@lezer/highlight";
import {
  closeSearchPanel as cmCloseSearchPanel,
  openSearchPanel as cmOpenSearchPanel,
  searchPanelOpen as cmSearchPanelOpen,
} from "@codemirror/search";
import { indentWithTab as cmIndentWithTab } from "@codemirror/commands";

import { python } from "@codemirror/lang-python";
import { javascript } from "@codemirror/lang-javascript";
import { html } from "@codemirror/lang-html";
import { css } from "@codemirror/lang-css";
import { json } from "@codemirror/lang-json";
import { yaml } from "@codemirror/lang-yaml";
import { markdown } from "@codemirror/lang-markdown";
import { xml } from "@codemirror/lang-xml";
import { sql } from "@codemirror/lang-sql";
import { shell } from "@codemirror/legacy-modes/mode/shell";
import { toml } from "@codemirror/legacy-modes/mode/toml";
import { dockerFile } from "@codemirror/legacy-modes/mode/dockerfile";
import { nginx } from "@codemirror/legacy-modes/mode/nginx";

window.CM = {
  EditorView,
  EditorState,
  basicSetup,
  keymap: cmKeymap,
  indentWithTab: cmIndentWithTab,
  HighlightStyle,
  syntaxHighlighting,
  tags: cmTags,
  openSearchPanel: cmOpenSearchPanel,
  searchPanelOpen: cmSearchPanelOpen,
  closeSearchPanel: cmCloseSearchPanel,
  langs: {
    python,
    javascript,
    html,
    css,
    json,
    yaml,
    markdown,
    xml,
    sql,
    shell: () => StreamLanguage.define(shell),
    toml: () => StreamLanguage.define(toml),
    dockerfile: () => StreamLanguage.define(dockerFile),
    nginx: () => StreamLanguage.define(nginx),
  },
};
