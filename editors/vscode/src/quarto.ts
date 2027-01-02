// Lets Quarto use the engines that stand by. Quarto, or its extension, is started as always; only the terminals of VS
// Code find our stand-ins for the engines first, and those ask here. See crates/quicktex-cli/src/quarto.rs.

import { execFile } from "node:child_process";
import { randomBytes } from "node:crypto";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { promisify } from "node:util";
import * as vscode from "vscode";

import type { Typeset } from "./protocol";

const { t } = vscode.l10n;

/** Documents that Quarto renders. */
const SOURCE = /\.(qmd|rmd)$/i;
/** Nothing a stand-in says is longer. */
const LONGEST = 1 << 20;

export function isQuarto(document: vscode.TextDocument): boolean {
    return document.uri.scheme === "file" && SOURCE.test(document.fileName);
}

export class Quarto implements vscode.Disposable {
    private listening: net.Server | undefined;
    private starting = false;
    private readonly waiting = new Map<number, (done: boolean) => void>();
    private next = 0;
    /** The PDFs made so far, by document, the latest last. */
    private readonly made = new Map<string, string>();
    /** Those the running program knows. */
    private readonly known = new Set<string>();
    private readonly disposables: vscode.Disposable[];

    /** `ask` hands it to the program and says whether that is running. */
    constructor(
        private readonly context: vscode.ExtensionContext,
        private readonly program: () => string,
        private readonly log: vscode.LogOutputChannel,
        private readonly ask: (id: number, wanted: object) => boolean,
    ) {
        this.disposables = [
            vscode.workspace.onDidOpenTextDocument((document) => isQuarto(document) && void this.start()),
            vscode.workspace.onDidChangeConfiguration((change) => {
                if (change.affectsConfiguration("quicktex.quarto") || change.affectsConfiguration("quicktex.program")) {
                    this.stop();
                    void this.startIfUsed();
                }
            }),
        ];
        void this.startIfUsed();
    }

    /** Whether terminals opened from now on use the stand-ins. */
    get ready(): boolean {
        return this.listening !== undefined && !this.starting;
    }

    dispose(): void {
        this.disposables.forEach((one) => one.dispose());
        this.listening?.close();
    }

    private get terminals(): vscode.EnvironmentVariableCollection {
        return this.context.environmentVariableCollection;
    }

    private stop(): void {
        this.terminals.clear();
        this.listening?.close();
        this.listening = undefined;
    }

    /** Terminals stay as they are for people who don't use Quarto. */
    private async startIfUsed(): Promise<void> {
        const used =
            vscode.extensions.getExtension("quarto.quarto") !== undefined ||
            vscode.workspace.textDocuments.some(isQuarto) ||
            (await vscode.workspace.findFiles("**/*.qmd", undefined, 1)).length > 0;
        if (used) {
            await this.start();
        }
    }

    private async start(): Promise<void> {
        if (this.listening || this.starting || !vscode.workspace.getConfiguration("quicktex").get("quarto", true)) {
            return;
        }
        this.starting = true;
        try {
            const cache = this.context.globalStorageUri.fsPath;
            await fs.promises.mkdir(cache, { recursive: true });
            const options = { windowsHide: true };
            const { stdout } = await promisify(execFile)(this.program(), ["stand-ins", cache], options);
            const folder = stdout.trim();
            const pipe = await this.listen();
            const everywhere = { applyAtProcessCreation: true, applyAtShellIntegration: true };
            this.terminals.description = t("Quarto makes PDFs faster");
            // The same values as last time change nothing, so terminals that are still open stay as they are
            this.terminals.replace("QUICKTEX_STAND_IN", `${pipe}|${folder}`);
            this.terminals.prepend("PATH", folder + path.delimiter, everywhere);
            this.log.info(`ready for Quarto: ${folder}`);
        } catch (error) {
            this.log.warn(`not ready for Quarto: ${error}`);
        } finally {
            this.starting = false;
        }
    }

    /** Opens the pipe. It keeps its name, so that open terminals find it again after VS Code was restarted. */
    private async listen(): Promise<string> {
        for (let fresh = false; ; fresh = true) {
            let id = fresh ? undefined : this.context.workspaceState.get<string>("pipe");
            if (!id) {
                id = randomBytes(12).toString("hex");
                await this.context.workspaceState.update("pipe", id);
            }
            const name = `quicktex-${id}`;
            const pipe = process.platform === "win32" ? `\\\\.\\pipe\\${name}` : path.join(os.tmpdir(), `${name}.sock`);
            if (process.platform !== "win32" && !(await answers(pipe))) {
                // Left behind after a crash
                await fs.promises.rm(pipe, { force: true });
            }
            const server = net.createServer((socket) => this.serve(socket));
            const error = await new Promise<Error | undefined>((resolve) => {
                server.once("error", resolve);
                server.listen(pipe, () => resolve(undefined));
            });
            if (!error) {
                server.on("error", (later) => this.log.warn(`${later}`));
                this.listening = server;
                return pipe;
            }
            // Another window has it
            if (fresh) {
                throw error;
            }
        }
    }

    /** A stand-in asks: one line of JSON, and one word as the answer. */
    private serve(socket: net.Socket): void {
        let text = "";
        // It may have been stopped in the meantime
        socket.on("error", () => {});
        socket.setEncoding("utf8");
        socket.on("data", (more: string) => {
            text += more;
            if (text.length > LONGEST) {
                socket.destroy();
            } else if (text.endsWith("\n")) {
                void this.typeset(text).then((done) => socket.end(done ? "done\n" : "no\n"));
                text = "";
            }
        });
    }

    private typeset(line: string): Promise<boolean> {
        const id = this.next++;
        return new Promise((resolve) => {
            try {
                if (this.ask(id, JSON.parse(line) as object)) {
                    this.waiting.set(id, resolve);
                    return;
                }
            } catch (error) {
                this.log.warn(`${error}`);
            }
            resolve(false);
        });
    }

    /** The program's answer. */
    answer(event: Typeset): void {
        if (event.document && event.pdf) {
            const document = same(event.document);
            this.made.delete(document);
            this.made.set(document, event.pdf);
            this.known.add(document);
        }
        this.waiting.get(event.id)?.(event.done);
        this.waiting.delete(event.id);
    }

    /** Whether this document was rendered, so that it can be updated while typing. */
    follows(document: string): boolean {
        return this.known.has(same(document));
    }

    /** Whether any was. */
    get active(): boolean {
        return this.known.size > 0;
    }

    /** The program is gone, so Quarto has to go on without it. */
    gone(): void {
        this.known.clear();
        this.waiting.forEach((resolve) => resolve(false));
        this.waiting.clear();
    }

    /** The PDF of this document. If it has none, it may be included in the one rendered last. */
    pdf(document: string): string | undefined {
        const { dir, name } = path.parse(document);
        // The same as Quarto does for the .tex
        const stem = name.replace(/[ <>()|\\:&;#?*'/]/g, "-");
        const before = path.join(dir, ".quarto", "overglyph", stem, `${stem}.pdf`);
        return this.made.get(same(document)) ?? (fs.existsSync(before) ? before : [...this.made.values()].at(-1));
    }
}

/** Everybody spells drive letters differently. */
function same(file: string): string {
    return vscode.Uri.file(file).fsPath;
}

function answers(pipe: string): Promise<boolean> {
    return new Promise((resolve) => {
        const socket = net.connect(pipe, () => {
            socket.destroy();
            resolve(true);
        });
        socket.on("error", () => resolve(false));
    });
}
