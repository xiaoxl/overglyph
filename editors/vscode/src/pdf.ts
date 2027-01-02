// Our own PDF window. The pages are shown by web/view.ts; here is what needs files and editors.

import * as fs from "node:fs";
import * as path from "node:path";
import * as vscode from "vscode";

import type { FromView, Lines, Setup, Shown, ToView } from "./messages";

const { t } = vscode.l10n;

export const VIEWER = "quicktex.pdf";

/** So that different ways of writing a path can be compared. */
function real(file: string): string {
    let found = path.resolve(file);
    try {
        found = fs.realpathSync.native(found);
    } catch {
        // Not there (any more)
    }
    return process.platform === "win32" ? found.toLowerCase() : found;
}

/** Where the user is writing. */
interface Writing {
    path: string;
    line: number;
    part: number;
}

/** All PDF windows, and what connects them with the editors. */
export class Pdfs implements vscode.CustomReadonlyEditorProvider, vscode.Disposable {
    private readonly views = new Set<View>();
    private writing: Writing | undefined;
    /** Whether the PDFs show what is selected in an editor. */
    private marked = false;
    private readonly lines = vscode.window.createTextEditorDecorationType({
        isWholeLine: true,
        // As in the PDF
        backgroundColor: "rgba(255, 196, 0, 0.25)",
        overviewRulerColor: "rgba(255, 196, 0, 0.6)",
    });
    private readonly disposables: vscode.Disposable[];

    constructor(
        readonly folder: vscode.Uri,
        readonly log: vscode.LogOutputChannel,
    ) {
        const options = { webviewOptions: { retainContextWhenHidden: true } };
        this.disposables = [
            this.lines,
            vscode.window.registerCustomEditorProvider(VIEWER, this, options),
            vscode.window.onDidChangeTextEditorSelection((change) => this.moved(change)),
            vscode.workspace.onDidChangeTextDocument((change) => this.typed(change)),
            vscode.workspace.onDidChangeConfiguration((change) => {
                if (change.affectsConfiguration("quicktex.darkPages")) {
                    this.views.forEach((view) => view.say({ dark: this.dark() }));
                }
            }),
        ];
    }

    dispose(): void {
        this.disposables.forEach((one) => one.dispose());
    }

    openCustomDocument(uri: vscode.Uri): vscode.CustomDocument {
        return { uri, dispose: () => {} };
    }

    resolveCustomEditor(document: vscode.CustomDocument, panel: vscode.WebviewPanel): void {
        const view = new View(document.uri.fsPath, panel, this);
        this.views.add(view);
        this.count();
        panel.onDidDispose(() => {
            view.dispose();
            this.views.delete(view);
            this.count();
        });
    }

    /** Whether pages are dark in a dark theme. */
    dark(): boolean {
        return vscode.workspace.getConfiguration("quicktex").get("darkPages", true);
    }

    private count(): void {
        void vscode.commands.executeCommand("setContext", "quicktex.pdfOpen", this.views.size > 0);
    }

    /** Opens the search bar of the window that is being used. */
    search(): void {
        [...this.views].find((view) => view.panel.active)?.say({ search: {} });
    }

    /** What the windows show, for the tests. */
    shown(): (Shown | undefined)[] {
        return [...this.views].map((view) => view.shown);
    }

    /** This PDF has been made again. */
    refresh(pdf: string): void {
        const file = real(pdf);
        this.views.forEach((view) => real(view.file) === file && void view.load());
    }

    /** Shows the line with the cursor. Returns whether there is a window that knows the file. */
    show(editor: vscode.TextEditor): boolean {
        const line = editor.selection.active.line + 1;
        for (const view of this.views) {
            const files = view.numbers(editor.document.fileName);
            if (files.length > 0) {
                view.panel.reveal(undefined, true);
                view.say({ show: { files, line } });
                return true;
            }
        }
        return false;
    }

    /** What to mark now, for a window that has just read its source mapping. */
    welcome(view: View): void {
        const editor = vscode.window.activeTextEditor;
        view.say({ mark: { ...this.selected(view, editor), show: false } });
        const files = this.writing ? view.numbers(this.writing.path) : [];
        if (this.writing && files.length > 0) {
            view.say({ writing: { ...this.writing, files } });
        }
    }

    private selected(view: View, editor: vscode.TextEditor | undefined) {
        const range = editor?.selection;
        if (!editor || !range || range.isEmpty) {
            return { files: [], from: 0, to: 0 };
        }
        // Up to the start of a line doesn't include that line
        const last = range.end.character === 0 ? range.end.line : range.end.line + 1;
        return { files: view.numbers(editor.document.fileName), from: range.start.line + 1, to: last };
    }

    private moved({ textEditor, selections, kind }: vscode.TextEditorSelectionChangeEvent): void {
        if (kind !== undefined && kind !== vscode.TextEditorSelectionChangeKind.Command) {
            textEditor.setDecorations(this.lines, []);
        }
        const empty = selections[0]!.isEmpty;
        if (this.views.size === 0 || textEditor.document.uri.scheme !== "file" || (empty && !this.marked)) {
            return;
        }
        this.marked = !empty;
        this.views.forEach((view) => view.say({ mark: { ...this.selected(view, textEditor), show: true } }));
    }

    private typed({ document, contentChanges }: vscode.TextDocumentChangeEvent): void {
        const change = contentChanges[0];
        if (this.views.size === 0 || !change || document.uri.scheme !== "file") {
            return;
        }
        for (const editor of vscode.window.visibleTextEditors.filter((one) => one.document === document)) {
            editor.setDecorations(this.lines, []);
        }
        const inserted = change.text.split("\n");
        const line = change.range.start.line + inserted.length - 1;
        const column = inserted.length > 1 ? 0 : change.range.start.character;
        const length = document.lineAt(Math.min(line, document.lineCount - 1)).text.length;
        const part = Math.min(1, (column + inserted.at(-1)!.length) / Math.max(1, length));
        this.writing = { path: document.fileName, line: line + 1, part };
        this.views.forEach((view) => view.numbers(document.fileName).length > 0 && view.say({ typed: {} }));
    }

    /** Opens the source there. */
    async jump(file: string, line: number, from: vscode.WebviewPanel): Promise<void> {
        const document = await vscode.workspace.openTextDocument(vscode.Uri.file(file));
        const open = vscode.window.visibleTextEditors.find((editor) => editor.document === document)?.viewColumn;
        const tab = vscode.window.tabGroups.all.find((group) =>
            group.tabs.some(({ input }) => input instanceof vscode.TabInputText && real(input.uri.fsPath) === real(file)),
        );
        const other = vscode.window.tabGroups.all.find((group) => group.viewColumn !== from.viewColumn);
        const viewColumn = open ?? tab?.viewColumn ?? other?.viewColumn ?? vscode.ViewColumn.Beside;
        const at = Math.min(line, document.lineCount) - 1;
        const start = new vscode.Position(at, document.lineAt(at).firstNonWhitespaceCharacterIndex);
        const selection = new vscode.Range(start, start);
        const editor = await vscode.window.showTextDocument(document, { viewColumn, selection });
        editor.revealRange(selection, vscode.TextEditorRevealType.InCenterIfOutsideViewport);
        this.mark(new Map([[real(file), [at]]]));
    }

    /** Marks these lines (from 0) in the editors that show them, and no others. */
    mark(files: Map<string, number[]>): void {
        for (const editor of vscode.window.visibleTextEditors) {
            const lines = files.get(real(editor.document.fileName)) ?? [];
            const ranges = lines
                .filter((line) => line < editor.document.lineCount)
                .map((line) => editor.document.lineAt(line).range);
            editor.setDecorations(this.lines, ranges);
            if (ranges[0]) {
                editor.revealRange(ranges[0], vscode.TextEditorRevealType.InCenterIfOutsideViewport);
            }
        }
    }
}

/** One PDF window. */
class View {
    shown: Shown | undefined;
    /** The files of the source mapping: what they are called on disk, by number. */
    private files: string[] = [];
    private version = 0;
    /** What the files looked like when they were last read. */
    private stamp = "";
    private loading: Promise<void> = Promise.resolve();
    private readonly disposables: vscode.Disposable[] = [];

    constructor(
        readonly file: string,
        readonly panel: vscode.WebviewPanel,
        private readonly all: Pdfs,
    ) {
        const { webview } = panel;
        webview.options = { enableScripts: true, localResourceRoots: [all.folder] };
        // Other programs may make the PDF too. While they write it, this is called many times
        let soon: NodeJS.Timeout | undefined;
        const changed = () => {
            clearTimeout(soon);
            soon = setTimeout(() => void this.load(), 250);
        };
        const pattern = new vscode.RelativePattern(vscode.Uri.file(path.dirname(file)), path.basename(file));
        const watcher = vscode.workspace.createFileSystemWatcher(pattern);
        this.disposables.push(
            watcher,
            watcher.onDidChange(changed),
            watcher.onDidCreate(changed),
            webview.onDidReceiveMessage((message: FromView) => this.heard(message)),
            { dispose: () => clearTimeout(soon) },
        );
        webview.html = this.html(webview);
    }

    dispose(): void {
        this.disposables.forEach((one) => one.dispose());
    }

    say(message: ToView): void {
        void this.panel.webview.postMessage(message);
    }

    /** The numbers that mean this file. */
    numbers(file: string): number[] {
        const wanted = real(file);
        return this.files.flatMap((name, i) => (name === wanted ? [i] : []));
    }

    /** Reads the PDF again if it changed. */
    load(): Promise<void> {
        return (this.loading = this.loading.then(async () => {
            const base = this.file.replace(/\.pdf$/i, "");
            const names = [this.file, `${base}.synctex.gz`, `${base}.synctex`, `${base}.lines.json`];
            const look = () =>
                Promise.all(names.map((name) => fs.promises.stat(name).then((s) => `${s.mtimeMs}:${s.size}`, () => "")));
            const stamps = await look();
            const stamp = stamps.join();
            if (!stamps[0] || stamp === this.stamp) {
                return;
            }
            try {
                const read = async (name: string) => new Uint8Array(await fs.promises.readFile(name));
                const pdf = await read(this.file);
                const sync = stamps[1] ? await read(names[1]!) : stamps[2] ? await read(names[2]!) : null;
                const lines = stamps[3] ? (JSON.parse(await fs.promises.readFile(names[3]!, "utf8")) as Lines) : null;
                this.stamp = stamp;
                this.version += 1;
                this.say({ open: { version: this.version, pdf, sync, lines } });
            } catch (error) {
                this.all.log.warn(`${this.file}: ${error}`);
            }
        }));
    }

    private heard(message: FromView): void {
        if ("ready" in message) {
            // Also when VS Code made the window again, for example after moving it
            this.stamp = "";
            this.say({ dark: this.all.dark() });
            void this.load();
        } else if ("files" in message) {
            if (message.files.version === this.version) {
                const folder = path.dirname(this.file);
                this.files = message.files.names.map((name) => real(path.resolve(folder, name)));
                this.all.welcome(this);
            }
        } else if ("jump" in message) {
            const file = this.files[message.jump.file];
            if (file) {
                this.all.jump(file, message.jump.line, this.panel).catch((error) => this.all.log.warn(String(error)));
            }
        } else if ("selected" in message) {
            const files = new Map<string, number[]>();
            for (const { file, line } of message.selected) {
                const name = this.files[file];
                if (name) {
                    files.set(name, [...(files.get(name) ?? []), line - 1]);
                }
            }
            this.all.mark(files);
        } else if ("link" in message) {
            const link = vscode.Uri.parse(message.link);
            if (["http", "https", "mailto"].includes(link.scheme)) {
                void vscode.env.openExternal(link);
            }
        } else if ("dark" in message) {
            const settings = vscode.workspace.getConfiguration("quicktex");
            void settings.update("darkPages", message.dark, vscode.ConfigurationTarget.Global);
        } else if ("shown" in message) {
            this.shown = message.shown;
            const { marks, ...rest } = message.shown;
            this.all.log.debug(`PDF ${JSON.stringify({ ...rest, marks: marks.length / 5 })}`);
        } else {
            this.all.log.warn(`PDF: ${message.failed}`);
        }
    }

    private html(webview: vscode.Webview): string {
        const uri = (...parts: string[]) => webview.asWebviewUri(vscode.Uri.joinPath(this.all.folder, ...parts)).toString();
        const web = (name: string) => uri("out", "web", name);
        const setup: Setup = { glue: web("foliosync.js"), worker: web("worker.js"), wasm: web("foliosync_bg.wasm") };
        const from = webview.cspSource;
        const rules = [
            "default-src 'none'",
            `style-src ${from} 'unsafe-inline'`,
            `script-src ${from} 'wasm-unsafe-eval'`,
            `connect-src ${from}`,
            "worker-src blob:",
        ];
        const button = (id: string, label: string, title: string) =>
            `<button id="${id}" title="${title}" aria-label="${title}">${label}</button>`;
        return `<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${rules.join("; ")}">
<link rel="stylesheet" href="${uri("media", "view.css")}">
<script type="application/json" id="setup">${JSON.stringify(setup).replaceAll("<", "\\u003c")}</script>
</head>
<body>
<div id="scroller" tabindex="0"><div id="pages"></div></div>
<div id="error" hidden></div>
<div id="outline" hidden></div>
<div id="search" hidden>
<input id="query" type="text" spellcheck="false" placeholder="${t("Find")}" aria-label="${t("Find")}"><span id="count"></span>
${button("before", "↑", t("Previous Match"))}${button("after", "↓", t("Next Match"))}${button("close", "×", t("Close"))}
</div>
<div id="bar">
${button("contents", "☰", t("Contents"))}
${button("previous", "‹", t("Previous Page"))}<span id="page"></span>${button("next", "›", t("Next Page"))}
${button("smaller", "−", t("Zoom Out"))}${button("zoom", "", t("Fit to Width"))}${button("larger", "+", t("Zoom In"))}
${button("find", "⌕", t("Find"))}${button("dark", "☾", t("Dark Pages"))}
</div>
<script type="module" src="${web("view.js")}"></script>
</body>
</html>`;
    }
}
