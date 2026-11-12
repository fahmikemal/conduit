// The configuration editor: CodeMirror 6 with YAML, in its own chunk that only the editor
// screen loads. It draws nothing with colours of its own: highlighting emits `tok-*` classes,
// line marks emit `cm-chg`, `cm-conflict` and `cm-err`, secret placeholders `cm-secret`, and
// the console's stylesheet (the `.editor` rules in app.css) styles them from its tokens.

import { defaultKeymap, history, historyKeymap, indentLess, indentMore } from "@codemirror/commands";
import { yaml } from "@codemirror/lang-yaml";
import { indentUnit, syntaxHighlighting } from "@codemirror/language";
import { highlightSelectionMatches, search, searchKeymap } from "@codemirror/search";
import { EditorState, Prec, RangeSetBuilder, StateEffect, StateField } from "@codemirror/state";
import {
  Decoration,
  type DecorationSet,
  drawSelection,
  EditorView,
  gutter,
  GutterMarker,
  gutterLineClass,
  highlightActiveLineGutter,
  keymap,
  lineNumbers,
  MatchDecorator,
  ViewPlugin,
  type ViewUpdate,
} from "@codemirror/view";
import { classHighlighter } from "@lezer/highlight";

/** A line's mark: changed against the base, a conflict marker, or where validation failed. */
export type Mark = "chg" | "conflict" | "err";
/** Marks by line number (1-based). */
export type Marks = Map<number, Mark>;

export interface YamlEditor {
  /** Make the document `text`, changing only the part that differs. */
  setText(text: string): void;
  setMarks(marks: Marks): void;
  /** Put the cursor at offset `pos` and bring it into view, near the top or centred. */
  select(pos: number, at?: "start" | "center"): void;
  destroy(): void;
}

export interface Options {
  text: string;
  label: string;
  describedBy: string;
  onChange(text: string): void;
  /** Ctrl+Enter (Cmd+Enter). */
  onSubmit(): void;
}

const setMarks = StateEffect.define<Marks>();
const marks = StateField.define<Marks>({
  create: () => new Map(),
  update(value, tr) {
    for (const e of tr.effects) if (e.is(setMarks)) value = e.value;
    return value;
  },
});

/** The marks that fall inside the document, in line order. */
function inOrder(state: EditorState): [number, Mark][] {
  const n = state.doc.lines;
  return [...state.field(marks)].filter(([line]) => line >= 1 && line <= n).sort((a, b) => a[0] - b[0]);
}

const lineDeco = {
  chg: Decoration.line({ class: "cm-chg" }),
  conflict: Decoration.line({ class: "cm-conflict" }),
  err: Decoration.line({ class: "cm-err" }),
};
const lineTint = EditorView.decorations.compute(["doc", marks], (state) => {
  const b = new RangeSetBuilder<Decoration>();
  for (const [line, m] of inOrder(state)) {
    const at = state.doc.line(line).from;
    b.add(at, at, lineDeco[m]);
  }
  return b.finish();
});

/** Tints every gutter cell of a marked line, as the line itself. */
class GutterTint extends GutterMarker {
  constructor(cls: string) {
    super();
    this.elementClass = cls;
  }
}
const gutterDeco = { chg: new GutterTint("cm-chg"), conflict: new GutterTint("cm-conflict"), err: new GutterTint("cm-err") };
const gutterTint = gutterLineClass.compute(["doc", marks], (state) => {
  const b = new RangeSetBuilder<GutterMarker>();
  for (const [line, m] of inOrder(state)) {
    const at = state.doc.line(line).from;
    b.add(at, at, gutterDeco[m]);
  }
  return b.finish();
});

/** The mark column: `~` for a changed line, the failed and warning shapes for the others. */
class Glyph extends GutterMarker {
  constructor(readonly mark: Mark) {
    super();
  }
  override eq(other: Glyph): boolean {
    return other.mark === this.mark;
  }
  override toDOM(): Node {
    const s = document.createElement("span");
    if (this.mark === "chg") s.textContent = "~";
    else s.className = this.mark === "err" ? "g g-bad" : "g g-warn";
    return s;
  }
}
const glyphs = { chg: new Glyph("chg"), conflict: new Glyph("conflict"), err: new Glyph("err") };
const markGutter = gutter({
  class: "cm-marks",
  lineMarker(view, line) {
    const m = view.state.field(marks).get(view.state.doc.lineAt(line.from).number);
    return m ? glyphs[m] : null;
  },
  lineMarkerChange: (u) => u.startState.field(marks) !== u.state.field(marks),
  initialSpacer: () => glyphs.chg,
});

/** `<redacted:N>` keeps a stored secret: shown as a placeholder, not as text to edit. */
const secretMatcher = new MatchDecorator({ regexp: /<redacted:\d+>/g, decoration: Decoration.mark({ class: "cm-secret" }) });
const secrets = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;
    constructor(view: EditorView) {
      this.decorations = secretMatcher.createDeco(view);
    }
    update(u: ViewUpdate): void {
      this.decorations = secretMatcher.updateDeco(u, this.decorations);
    }
  },
  { decorations: (p) => p.decorations },
);

/** Tab: two spaces at the cursor (YAML has no tabs), or indents the selected lines. */
function tab(view: EditorView): boolean {
  if (view.state.selection.ranges.some((r) => !r.empty)) return indentMore(view);
  view.dispatch(view.state.update(view.state.replaceSelection("  "), { scrollIntoView: true, userEvent: "input" }));
  return true;
}

// The search panel's words, in the console's sentence case.
const phrases = EditorState.phrases.of({
  next: "Next",
  previous: "Previous",
  all: "All",
  "match case": "Match case",
  regexp: "Regexp",
  "by word": "By word",
  replace: "Replace",
  "replace all": "Replace all",
  close: "Close",
  go: "Go",
});

export function createEditor(parent: HTMLElement, o: Options): YamlEditor {
  // The text last sent out or set, so that setting it back is free.
  let last = o.text;
  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc: o.text,
      extensions: [
        lineNumbers(),
        markGutter,
        highlightActiveLineGutter(),
        history(),
        drawSelection(),
        EditorState.allowMultipleSelections.of(true),
        EditorState.tabSize.of(2),
        indentUnit.of("  "),
        yaml(),
        syntaxHighlighting(classHighlighter),
        highlightSelectionMatches(),
        search({ top: true }),
        phrases,
        marks,
        lineTint,
        gutterTint,
        secrets,
        Prec.highest(
          keymap.of([
            {
              key: "Mod-Enter",
              run: () => {
                o.onSubmit();
                return true;
              },
            },
          ]),
        ),
        keymap.of([
          ...searchKeymap,
          ...historyKeymap,
          { key: "Tab", run: tab, shift: indentLess },
          ...defaultKeymap,
          // After the panel and the selection have had it: Escape leaves the editor, for
          // keyboard users (Tab indents).
          {
            key: "Escape",
            run: (v) => {
              v.contentDOM.blur();
              return true;
            },
          },
        ]),
        // tabindex as well as contenteditable: checkers (axe) count only the former as
        // focusable, and the scroller around the content must hold something focusable.
        EditorView.contentAttributes.of({
          tabindex: "0",
          "aria-label": o.label,
          "aria-describedby": o.describedBy,
          spellcheck: "false",
          autocorrect: "off",
          autocapitalize: "none",
        }),
        EditorView.updateListener.of((u) => {
          if (!u.docChanged) return;
          last = u.state.doc.toString();
          o.onChange(last);
        }),
      ],
    }),
  });

  return {
    setText(text) {
      if (text === last) return;
      last = text;
      const cur = view.state.doc.toString();
      const max = Math.min(cur.length, text.length);
      let a = 0;
      while (a < max && cur.charCodeAt(a) === text.charCodeAt(a)) a++;
      let b = 0;
      while (b < max - a && cur.charCodeAt(cur.length - 1 - b) === text.charCodeAt(text.length - 1 - b)) b++;
      view.dispatch({ changes: { from: a, to: cur.length - b, insert: text.slice(a, text.length - b) } });
    },
    setMarks(m) {
      view.dispatch({ effects: setMarks.of(m) });
    },
    select(pos, at = "center") {
      const p = Math.max(0, Math.min(pos, view.state.doc.length));
      view.dispatch({
        selection: { anchor: p },
        effects: EditorView.scrollIntoView(p, at === "start" ? { y: "start", yMargin: 80 } : { y: "center" }),
      });
      view.focus();
    },
    destroy() {
      view.destroy();
    },
  };
}
