import * as vscode from "vscode";

import type { Held, Problem, Result } from "./protocol";

const LEVELS = {
    error: vscode.DiagnosticSeverity.Error,
    warning: vscode.DiagnosticSeverity.Warning,
    layout: vscode.DiagnosticSeverity.Information,
};

/** The problems of each document, marked in its files. */
export class Faults implements vscode.Disposable {
    private readonly problems = vscode.languages.createDiagnosticCollection("quicktex");
    private readonly held = vscode.languages.createDiagnosticCollection("quicktex-held");
    /** Which files have marks, for each main file. */
    private readonly marked = new Map<string, vscode.Uri[]>();

    dispose(): void {
        this.problems.dispose();
        this.held.dispose();
    }

    set(result: Result): void {
        this.held.clear();
        const files = new Map<string, vscode.Diagnostic[]>();
        for (const problem of result.problems) {
            const file = problem.file ?? result.main;
            files.set(file, [...(files.get(file) ?? []), mark(problem)]);
        }
        this.marked.get(result.main)?.forEach((uri) => this.problems.delete(uri));
        const uris = [...files].map(([file, marks]) => {
            const uri = vscode.Uri.file(file);
            this.problems.set(uri, marks);
            return uri;
        });
        this.marked.set(result.main, uris);
    }

    /** Half-written text is no error yet, so this only hints at it. */
    hold(held: Held): void {
        this.held.clear();
        if (held.file && held.line) {
            const message = holds(held);
            this.held.set(vscode.Uri.file(held.file), [mark({ level: "layout", message, file: null, line: held.line })]);
        }
    }

    release(): void {
        this.held.clear();
    }
}

export function holds(held: Held): string {
    const why = held.open ? vscode.l10n.t("{0} is not closed yet", held.open) : held.message;
    return vscode.l10n.t("The PDF is not updated: {0}", why ?? vscode.l10n.t("something is not finished yet"));
}

function mark(problem: Problem): vscode.Diagnostic {
    const line = Math.max((problem.line ?? 1) - 1, 0);
    // VS Code cuts this off at the end of the line
    const range = new vscode.Range(line, 0, line, Number.MAX_SAFE_INTEGER);
    const diagnostic = new vscode.Diagnostic(range, problem.message, LEVELS[problem.level]);
    diagnostic.source = "LaTeX";
    return diagnostic;
}
