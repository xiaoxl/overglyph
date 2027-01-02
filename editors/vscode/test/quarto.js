const assert = require("node:assert");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const vscode = require("vscode");

const { sleep, until } = require("./until");

exports.run = async () => {
    try {
        await suite();
    } catch (error) {
        if (process.platform === "win32") {
            // Something may be stuck
            const list = "Get-CimInstance Win32_Process | Sort-Object CreationDate | Select-Object -Last 45 | ForEach-Object { '{0} {1} {2:HH:mm:ss} {3} {4}' -f $_.ProcessId, $_.ParentProcessId, $_.CreationDate, $_.Name, $_.CommandLine }";
            console.log(spawnSync("powershell", ["-NoProfile", "-Command", list], { encoding: "utf8" }).stdout);
        }
        throw error;
    } finally {
        // Its answer ends up in the log
        await vscode.commands.executeCommand("quicktex.report");
        await sleep(1000);
    }
};

async function suite() {
    const root = vscode.workspace.workspaceFolders[0].uri.fsPath;
    const file = (name) => path.join(root, name);
    const ours = vscode.extensions.getExtension("xiaoxl.quicktex");
    const theirs = vscode.extensions.getExtension("quarto.quarto");
    const { document } = await vscode.window.showTextDocument(vscode.Uri.file(file("my paper.qmd")));
    await until("activated", () => ours.isActive && theirs.isActive);
    await until("ready for Quarto", () => ours.exports.quarto());

    // Quarto's own extension starts Quarto
    await vscode.commands.executeCommand("quarto.preview");
    const lines = file(".quarto/overglyph/my-paper/my-paper.lines.json");
    await until("typeset by us", () => fs.existsSync(lines), 120);
    await until("rendered by Quarto", () => fs.existsSync(file("my-paper.pdf")));
    assert(!fs.existsSync(file("my-paper.synctex.gz")), "nothing that Quarto doesn't leave there");
    await sleep(3000);

    const shown = () => ours.exports.shown()[0];
    let editor = await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
    await vscode.commands.executeCommand("quicktex.view");
    await until("our PDF window drawn", () => shown()?.drawn.length > 0);

    const line = (text, start) => text.split(/\r?\n/).findIndex((one) => one.startsWith(start));
    const select = (at) => (editor.selection = new vscode.Selection(at, 0, at, 4));
    editor = await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
    select(line(document.getText(), "Words."));
    const first = await until("selected line marked", () => shown().marks.length === 5 && shown().marks);
    select(line(document.getText(), "Last."));
    await until("a later line is further down", () => shown().marks.length === 5 && shown().marks[2] > first[2]);
    const last = shown().marks;

    for (const word of ["Two.", "Three."]) {
        const { version } = shown();
        const edit = new vscode.WorkspaceEdit();
        edit.insert(document.uri, new vscode.Position(line(document.getText(), "Words."), 0), `${word}\n\n`);
        assert(await vscode.workspace.applyEdit(edit));
        await document.save();
        await until("from saving to the new PDF", () => shown().version > version && shown().drawn.length > 0);
        await sleep(3000);
    }
    await until("the mark moved with its line", () => shown().marks[2] > last[2]);

    // Without saving
    const result = fs.readFileSync(file("my-paper.pdf"));
    for (const word of ["Four.", "Five.", "Six."]) {
        const { version } = shown();
        const edit = new vscode.WorkspaceEdit();
        edit.insert(document.uri, new vscode.Position(line(document.getText(), "Words."), 0), `${word}\n\n`);
        assert(await vscode.workspace.applyEdit(edit));
        await until("updated while typing", () => shown().version > version && shown().drawn.length > 0);
        await sleep(2000);
    }
    assert(document.isDirty && fs.readFileSync(file("my-paper.pdf")).equals(result), "what is saved stays");
    assert(!fs.existsSync(file("my-paper.tex")));
    await document.save();

    const part = await vscode.workspace.openTextDocument(file("part.qmd"));
    editor = await vscode.window.showTextDocument(part, vscode.ViewColumn.One);
    select(0);
    await until("line of the included file marked", () => shown().marks.length === 5 && shown().marks[2] !== last[2]);
}
