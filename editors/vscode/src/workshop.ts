// Working together with LaTeX Workshop: it shows the PDF, we build.

import * as vscode from "vscode";

const ID = "James-Yu.latex-workshop";
/** Its PDF tab, which opens exactly the file it is given. */
const VIEWER = "latex-workshop-pdf-hook";
const AUTO_BUILD = "latex.autoBuild.run";

export function workshop(): vscode.Extension<unknown> | undefined {
    return vscode.extensions.getExtension(ID);
}

/** The folder its results go in, relative to the main file, or undefined if we can't put them there. */
export function outDir(scope: vscode.Uri): string | undefined {
    const set = vscode.workspace.getConfiguration("latex-workshop", scope).get<string>("latex.outDir");
    const inside = (set || ".").replace(/^%DIR(_W32)?%[\\/]?/, "").replaceAll("\\", "/") || ".";
    const outside = /%|^\/|^[a-z]:/i.test(inside) || inside.split("/").includes("..");
    return outside ? undefined : inside;
}

/** It notices a new PDF by itself, but only after a while. */
export function refresh(): void {
    if (workshop()?.isActive) {
        void vscode.commands.executeCommand("latex-workshop.refresh-viewer");
    }
}

export async function view(pdf: vscode.Uri): Promise<void> {
    if (workshop()) {
        const beside = { viewColumn: vscode.ViewColumn.Beside, preserveFocus: true, preview: false };
        await vscode.commands.executeCommand("vscode.openWith", pdf, VIEWER, beside);
    } else {
        await vscode.env.openExternal(pdf);
    }
}

/** Our package turns its automatic builds off by default. If the user turned them on, everything is built twice. */
export async function checkBuilds(memory: vscode.Memento, scope: vscode.Uri): Promise<void> {
    const key = "toldAboutAutoBuild";
    const settings = vscode.workspace.getConfiguration("latex-workshop", scope);
    if (!workshop() || settings.get<string>(AUTO_BUILD) === "never" || memory.get(key)) {
        return;
    }
    await memory.update(key, true);
    const off = vscode.l10n.t("Turn It Off There");
    const text = vscode.l10n.t("LaTeX Workshop builds automatically too, so everything is built twice.");
    if ((await vscode.window.showInformationMessage(text, off)) !== off) {
        return;
    }
    const set = settings.inspect<string>(AUTO_BUILD);
    const places: [string | undefined, vscode.ConfigurationTarget][] = [
        [set?.globalValue, vscode.ConfigurationTarget.Global],
        [set?.workspaceValue, vscode.ConfigurationTarget.Workspace],
        [set?.workspaceFolderValue, vscode.ConfigurationTarget.WorkspaceFolder],
    ];
    for (const [value, target] of places) {
        if (value !== undefined) {
            await settings.update(AUTO_BUILD, "never", target);
        }
    }
}
