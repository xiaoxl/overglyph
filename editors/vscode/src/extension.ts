import * as path from "node:path";
import * as vscode from "vscode";

import { Faults } from "./faults";
import * as pdf from "./pdf";
import type { Event, Off, Place, Result } from "./protocol";
import { isQuarto, Quarto } from "./quarto";
import { Server } from "./server";
import { Status } from "./status";
import * as workshop from "./workshop";

const { t } = vscode.l10n;

/** Documents that LaTeX reads. */
const SOURCE = /\.(tex|ltx|bib|sty|cls|tikz|def|bst)$/i;
/** After this many crashes, don't start the program again until the user asks for a build. */
const CRASHES = 3;

let builder: Builder | undefined;

/** What is returned is for the tests only. */
export function activate(context: vscode.ExtensionContext): object {
    const mine = (builder = new Builder(context));
    context.subscriptions.push(mine);
    return { shown: () => mine.pdfs.shown(), quarto: () => mine.quarto.ready };
}

/** VS Code waits a few seconds for this, so the engines can end and clean up. */
export function deactivate(): Promise<void> | undefined {
    return builder?.end();
}

function isSource(document: vscode.TextDocument): boolean {
    return document.uri.scheme === "file" && SOURCE.test(document.fileName);
}

/** With another encoding, the saved file won't look like the text we would send. */
function isPlain(document: vscode.TextDocument): boolean {
    return document.encoding === "utf8" || document.encoding === "utf8bom";
}

class Builder implements vscode.Disposable {
    private server: Server | undefined;
    private crashes = 0;
    private readonly log = vscode.window.createOutputChannel("QuickTeX", { log: true });
    readonly pdfs: pdf.Pdfs;
    readonly quarto: Quarto;
    private readonly faults = new Faults();
    private readonly status = new Status();
    /** Unsaved texts the program knows. */
    private readonly sent = new Set<string>();
    /** Why a file that is being saved is saved. */
    private readonly reasons = new Map<string, vscode.TextDocumentSaveReason>();
    /** Files saved because a build is about to start anyway. */
    private readonly quiet = new Set<string>();
    private last: Result | undefined;
    private readonly disposables: vscode.Disposable[];

    constructor(private readonly context: vscode.ExtensionContext) {
        const command = (name: string, run: () => unknown) => vscode.commands.registerCommand(`quicktex.${name}`, run);
        this.pdfs = new pdf.Pdfs(context.extensionUri, this.log);
        this.quarto = new Quarto(context, () => this.program(), this.log, (id, wanted) => {
            const server = this.start();
            server?.say({ typeset: { ...wanted, id } });
            return server !== undefined;
        });
        // Theirs has the key that we use otherwise
        const look = () => vscode.commands.executeCommand("setContext", "quicktex.workshop", !!workshop.workshop());
        void look();
        this.disposables = [
            vscode.extensions.onDidChange(look),
            this.quarto,
            this.pdfs,
            this.log,
            this.faults,
            this.status,
            vscode.workspace.onDidChangeTextDocument((change) => this.changed(change)),
            vscode.workspace.onWillSaveTextDocument(({ document, reason }) => {
                this.reasons.set(document.fileName, reason);
            }),
            vscode.workspace.onDidSaveTextDocument((document) => this.saved(document)),
            vscode.workspace.onDidCloseTextDocument((document) => this.discarded(document)),
            vscode.workspace.onDidChangeConfiguration((change) => {
                if (change.affectsConfiguration("quicktex.program")) {
                    void this.end();
                } else if (change.affectsConfiguration("quicktex") || change.affectsConfiguration("latex-workshop")) {
                    this.configure();
                }
            }),
            vscode.window.onDidChangeActiveTextEditor((editor) => this.status.show(!!editor && isSource(editor.document))),
            command("build", () => this.build(false)),
            command("buildFully", () => this.build(true)),
            command("stop", () => this.server?.say({ stop: {} })),
            command("view", () => this.view()),
            command("showInPdf", () => this.showInPdf()),
            command("findInPdf", () => this.pdfs.search()),
            command("report", () => this.start()?.say({ report: {} })),
            command("menu", () => this.menu()),
        ];
        const active = vscode.window.activeTextEditor?.document;
        this.status.show(!!active && isSource(active));
    }

    dispose(): void {
        void this.end();
        this.disposables.forEach((one) => one.dispose());
    }

    async end(): Promise<void> {
        const server = this.server;
        this.server = undefined;
        this.sent.clear();
        this.status.reset();
        this.quarto.gone();
        await server?.close();
    }

    private settings(scope?: vscode.Uri): vscode.WorkspaceConfiguration {
        return vscode.workspace.getConfiguration("quicktex", scope ?? vscode.window.activeTextEditor?.document.uri);
    }

    private place(document: vscode.TextDocument): Place {
        const root = vscode.workspace.getWorkspaceFolder(document.uri)?.uri.fsPath;
        const main = this.settings(document.uri).get<string>("mainFile");
        const from = root ?? path.dirname(document.fileName);
        return { path: document.fileName, root, main: main ? path.resolve(from, main) : undefined };
    }

    private program(): string {
        const name = process.platform === "win32" ? "quicktex.exe" : "quicktex";
        return this.settings().get<string>("program") || this.context.asAbsolutePath(path.join("bin", name));
    }

    /** The running program; starts it if need be. Nothing runs before there is something to do. */
    private start(): Server | undefined {
        if (this.server || this.crashes >= CRASHES) {
            return this.server;
        }
        const program = this.program();
        const server = new Server(
            program,
            (event) => this.heard(event),
            (line) => this.log.warn(line),
            (why) => {
                if (this.server !== server) {
                    return;
                }
                this.log.error(`${program}: ${why}`);
                this.crashes += 1;
                this.server = undefined;
                this.sent.clear();
                this.quarto.gone();
                this.status.failed(t("QuickTeX stopped unexpectedly: {0}", why));
                if (this.crashes >= CRASHES) {
                    void vscode.window.showErrorMessage(t("QuickTeX stopped unexpectedly: {0}", why));
                }
            },
        );
        this.server = server;
        this.configure();
        // Other files may have been changed before this one
        vscode.workspace.textDocuments.filter((document) => document.isDirty).forEach((document) => this.send(document));
        return server;
    }

    private configure(): void {
        const settings = this.settings();
        const scope = vscode.window.activeTextEditor?.document.uri;
        const theirs = workshop.workshop() && scope ? workshop.outDir(scope) : ".";
        const out = settings.get<string>("outDir") || theirs;
        if (out === undefined) {
            this.log.warn("LaTeX Workshop puts results outside the main file's folder; using that folder instead");
        }
        this.server?.say({
            settings: {
                engine: settings.get("engine", "pdflatex"),
                out: out ?? ".",
                tex: settings.get("texFolder", ""),
                cache: this.context.globalStorageUri.fsPath,
                live: settings.get("live", true),
                standby: settings.get("standby", true),
                standby_edit: settings.get("standbyEdit", true),
                standby_save: settings.get("standbySave", true),
                standby_minutes: settings.get("standbyMinutes", 10),
            },
        });
    }

    private send(document: vscode.TextDocument): void {
        if (this.follows(document) && isPlain(document)) {
            this.sent.add(document.fileName);
            this.server?.say({ changed: { ...this.place(document), text: document.getText() } });
        }
    }

    /** Whether the program wants to know what happens to this document. */
    private follows(document: vscode.TextDocument): boolean {
        return isSource(document) || (isQuarto(document) && this.quarto.follows(document.fileName));
    }

    private changed({ document }: vscode.TextDocumentChangeEvent): void {
        if (!this.follows(document)) {
            return;
        }
        // The first change after saving comes in two parts: the new text, while the document doesn't count as unsaved yet,
        // and then that it does, without any changes
        if (document.isDirty) {
            // Before the first build nothing is updated while typing, so the program isn't needed yet
            if (this.server) {
                this.send(document);
            }
        } else {
            // Undone, reverted, or about to be reported as saved
            setTimeout(() => !document.isDirty && this.discarded(document), 50);
        }
    }

    private discarded(document: vscode.TextDocument): void {
        if (this.sent.delete(document.fileName)) {
            this.server?.say({ discarded: { path: document.fileName } });
        }
    }

    private saved(document: vscode.TextDocument): void {
        const name = document.fileName;
        const reason = this.reasons.get(name) ?? vscode.TextDocumentSaveReason.Manual;
        this.reasons.delete(name);
        if (isQuarto(document) && this.quarto.active) {
            // Quarto may be about to render it, and another build would be in its way
            this.sent.delete(name);
            this.server?.say({ saved: { ...this.place(document), auto: true } });
            return;
        }
        if (!isSource(document)) {
            return;
        }
        this.sent.delete(name);
        const asked = reason === vscode.TextDocumentSaveReason.Manual && !this.quiet.has(name);
        const auto = !asked || !this.settings(document.uri).get("buildOnSave", true);
        // Saving by itself is no reason to start anything
        const server = auto ? this.server : this.start();
        server?.say({ saved: { ...this.place(document), auto } });
        if (!auto) {
            void workshop.checkBuilds(this.context.globalState, document.uri);
        }
    }

    private async build(full: boolean): Promise<void> {
        const document = vscode.window.activeTextEditor?.document;
        if (!document || !isSource(document)) {
            void vscode.window.showInformationMessage(t("Open a LaTeX file first."));
            return;
        }
        for (const dirty of vscode.workspace.textDocuments.filter((one) => one.isDirty && isSource(one))) {
            this.quiet.add(dirty.fileName);
            const saved = await dirty.save();
            this.quiet.delete(dirty.fileName);
            if (!saved) {
                return;
            }
        }
        this.crashes = 0;
        this.start()?.say({ build: { ...this.place(document), full } });
    }

    private async view(): Promise<void> {
        const beside = { viewColumn: vscode.ViewColumn.Beside, preserveFocus: true, preview: false };
        const document = vscode.window.activeTextEditor?.document;
        if (document && isQuarto(document)) {
            const made = this.quarto.pdf(document.fileName);
            if (made) {
                // Nobody else can connect it with the .qmd
                await vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(made), pdf.VIEWER, beside);
            } else {
                void vscode.window.showInformationMessage(
                    t("There is no PDF yet. Render the document as PDF with Quarto first, in a new terminal."),
                );
            }
            return;
        }
        if (!this.last?.pdf) {
            void vscode.window.showInformationMessage(t("There is no PDF yet. Save or build the document first."));
            return;
        }
        // Theirs if it is there, unless the user wants ours
        const theirs = workshop.workshop() && this.settings().get("pdfWindow") !== "quicktex";
        const viewer = theirs ? workshop.VIEWER : pdf.VIEWER;
        await vscode.commands.executeCommand("vscode.openWith", vscode.Uri.file(this.last.pdf), viewer, beside);
    }

    private async showInPdf(): Promise<void> {
        const editor = vscode.window.activeTextEditor;
        if (editor && !this.pdfs.show(editor)) {
            void vscode.window.showInformationMessage(t("This file is not in the PDF that is open."));
        }
    }

    private async menu(): Promise<void> {
        const item = (label: string, command: string) => ({ label, command });
        const picked = await vscode.window.showQuickPick(
            [
                item(`$(play) ${t("Build")}`, "quicktex.build"),
                item(`$(debug-rerun) ${t("Build from Scratch with latexmk")}`, "quicktex.buildFully"),
                item(`$(stop-circle) ${t("Stop Building")}`, "quicktex.stop"),
                item(`$(open-preview) ${t("View PDF")}`, "quicktex.view"),
                item(`$(info) ${t("Show What Was Done and Why")}`, "quicktex.report"),
            ],
            { placeHolder: this.status.detail },
        );
        if (picked) {
            await vscode.commands.executeCommand(picked.command);
        }
    }

    private heard(event: Event): void {
        if (event.event !== "report" && event.event !== "waiting") {
            const { problems: _, ...rest } = event as Result;
            this.log.debug(JSON.stringify(rest));
        }
        switch (event.event) {
            case "ready":
                this.log.info(`quicktex ${event.version}`);
                break;
            case "started":
                this.status.started(event.live);
                break;
            case "waiting":
                this.status.waiting(event.what, event.seconds ?? 0, event.busy);
                break;
            case "result":
                this.crashes = 0;
                this.last = this.quarto.follows(event.main) ? this.last : event;
                this.faults.set(event);
                this.status.result(event);
                if (event.pdf) {
                    this.pdfs.refresh(event.pdf);
                    workshop.refresh();
                }
                break;
            case "held":
                this.faults.hold(event);
                this.status.held(event);
                break;
            case "off":
                this.off(event);
                break;
            case "failed":
                this.status.failed(failure(event.why, event.message));
                if (event.why !== "no_main") {
                    void vscode.window.showErrorMessage(failure(event.why, event.message));
                }
                break;
            case "typeset":
                this.quarto.answer(event);
                if (event.done && !event.again && event.pdf) {
                    this.crashes = 0;
                    this.faults.clear(event.document);
                    this.status.quarto(event);
                    this.pdfs.refresh(event.pdf);
                }
                break;
            case "idle":
                this.status.idle();
                break;
            case "report":
                this.log.info(event.text);
                this.log.show(true);
                break;
        }
    }

    private off(event: Off): void {
        this.faults.release();
        this.status.off(event);
    }
}

function failure(why: string, message: string): string {
    switch (why) {
        case "no_main":
            return t("No main file with \\documentclass was found.");
        case "no_latexmk":
            return t("latexmk was not found. Is TeX installed and in PATH? You can also set quicktex.texFolder.");
        case "no_perl":
            return t("latexmk needs Perl, which was not found.");
        default:
            return message;
    }
}
