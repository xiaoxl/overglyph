const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const vscode = require("vscode");

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function until(what, check, seconds = 40) {
    const begun = Date.now();
    for (;;) {
        const found = await check();
        if (found) {
            console.log(`${what}: ${((Date.now() - begun) / 1000).toFixed(2)} s`);
            return found;
        }
        assert(Date.now() - begun < seconds * 1000, `timed out: ${what}`);
        await sleep(20);
    }
}

exports.run = async () => {
    try {
        await suite();
    } finally {
        // Its answer ends up in the log
        await vscode.commands.executeCommand("quicktex.report");
        await sleep(1000);
    }
};

async function suite() {
    const root = vscode.workspace.workspaceFolders[0].uri.fsPath;
    const file = (name) => path.join(root, name);
    const made = () => (fs.existsSync(file("main.pdf")) ? fs.statSync(file("main.pdf")).mtimeMs : 0);
    const { document } = await vscode.window.showTextDocument(vscode.Uri.file(file("ch/two.tex")));
    // One single change, like pasting
    const type = async (text) => {
        const edit = new vscode.WorkspaceEdit();
        edit.insert(document.uri, document.lineAt(document.lineCount - 1).range.end, text);
        assert(await vscode.workspace.applyEdit(edit));
    };
    const marks = (severity) =>
        vscode.languages.getDiagnostics(document.uri).filter((one) => one.source === "LaTeX" && one.severity === severity);

    const ours = vscode.extensions.getExtension("xiaoxl.quicktex");
    await until("activated", () => ours.isActive);
    const theirs = vscode.extensions.getExtension("James-Yu.latex-workshop");
    await until("LaTeX Workshop activated", () => theirs.isActive);
    const auto = vscode.workspace.getConfiguration("latex-workshop").get("latex.autoBuild.run");
    assert.equal(auto, "never", "it must not build as well");

    // Nothing happens before the user saves
    await type("Words.\n");
    await sleep(1500);
    assert(!fs.existsSync(file(".quicktex")) && !made());

    await document.save();
    await until("first build", made);
    await sleep(3000);
    await vscode.commands.executeCommand("quicktex.view");
    const tab = () => vscode.window.tabGroups.all.flatMap((group) => group.tabs).find((one) => one.label === "main.pdf");
    await until("PDF shown", tab);
    assert.equal(tab().input.viewType, "latex-workshop-pdf-hook");
    await vscode.window.showTextDocument(document, vscode.ViewColumn.One);

    for (const word of ["One.", "Two.", "Three."]) {
        const before = made();
        await type(`${word}\n`);
        await until("updated while typing, with the pause", () => made() > before);
        assert(document.isDirty);
        await sleep(1500);
    }

    // Half-written: the PDF stays, and the place is marked
    let before = made();
    await type("Half $x");
    const [half] = await until("half-written noticed", () => {
        const found = marks(vscode.DiagnosticSeverity.Information);
        return found.length > 0 && found;
    });
    assert.equal(half.range.start.line, document.lineCount - 1);
    assert.equal(made(), before);
    await type("$.\n");
    await until("updated again", () => made() > before);
    await until("mark gone", () => marks(vscode.DiagnosticSeverity.Information).length === 0);

    await sleep(1500);
    await type("\\oops\n");
    await document.save();
    await until("error marked", () => marks(vscode.DiagnosticSeverity.Error).length > 0);
    await vscode.commands.executeCommand("undo");
    await type("Fine.\n");
    await document.save();
    await until("error gone", () => marks(vscode.DiagnosticSeverity.Error).length === 0);

    before = made();
    await vscode.commands.executeCommand("quicktex.buildFully");
    await until("built from scratch", () => made() > before);
    await sleep(2000);
}
