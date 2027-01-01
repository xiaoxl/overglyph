// Runs suite.js in the real VS Code, together with LaTeX Workshop from the marketplace. Needs TeX, and the program in
// bin/.

const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { downloadAndUnzipVSCode, resolveCliArgsFromVSCodeExecutablePath, runTests } = require("@vscode/test-electron");

function showLogs(folder) {
    const logs = fs.readdirSync(folder, { recursive: true }).filter((name) => /(QuickTeX|LaTeX Workshop)\.log$/.test(name));
    for (const name of logs) {
        console.log(`==== ${name}\n${fs.readFileSync(path.join(folder, name), "utf8")}`);
    }
}

async function main() {
    const code = await downloadAndUnzipVSCode();
    const [cli, ...args] = resolveCliArgsFromVSCodeExecutablePath(code);
    const shell = process.platform === "win32";
    const install = [...args, "--install-extension", "James-Yu.latex-workshop"];
    const done = spawnSync(shell ? `"${cli}"` : cli, install, { stdio: "inherit", shell });
    if (done.status !== 0) {
        throw new Error("LaTeX Workshop could not be installed");
    }
    const folder = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), "quick tex "));
    fs.mkdirSync(path.join(folder, "ch"));
    const main = "\\documentclass{article}\n\\begin{document}\n\\section{One}\\label{one}\n\\input{ch/two}\n\\end{document}\n";
    fs.writeFileSync(path.join(folder, "main.tex"), main);
    fs.writeFileSync(path.join(folder, "ch", "two.tex"), "See \\ref{one}.\n");
    const data = fs.mkdtempSync(path.join(os.tmpdir(), "vsc"));
    await runTests({
        vscodeExecutablePath: code,
        extensionDevelopmentPath: path.resolve(__dirname, ".."),
        extensionTestsPath: path.join(__dirname, "suite.js"),
        launchArgs: [folder, "--disable-workspace-trust", "--user-data-dir", data, "--log", "xiaoxl.quicktex:debug"],
    }).finally(() => showLogs(path.join(data, "logs")));
    // Everything has ended with VS Code
    await new Promise((resolve) => setTimeout(resolve, 3000));
    const left = fs.readdirSync(path.join(folder, ".quicktex"), { withFileTypes: true });
    const engines = left.filter((entry) => entry.isDirectory()).map((entry) => entry.name);
    if (engines.length > 0) {
        throw new Error(`engines left behind: ${engines}`);
    }
    console.log("nothing left behind");
}

main().catch((error) => {
    console.error(error);
    process.exit(1);
});
