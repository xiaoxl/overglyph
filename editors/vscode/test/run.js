// Runs the tests in the real VS Code, together with other extensions from the marketplace: suite.js with LaTeX Workshop
// and quarto.js with Quarto's, or only those named as arguments. Needs TeX, for the second one Quarto, and the program
// in bin/.

const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { downloadAndUnzipVSCode, resolveCliArgsFromVSCodeExecutablePath, runTests } = require("@vscode/test-electron");

const SUITES = {
    suite: {
        extension: "James-Yu.latex-workshop",
        logs: /(QuickTeX|LaTeX Workshop)\.log$/,
        files: {
            "main.tex":
                "\\documentclass{article}\n\\begin{document}\n\\section{One}\\label{one}\n\\input{ch/two}\n\\end{document}\n",
            "ch/two.tex": "See \\ref{one}.\n",
        },
        /** Folders in here belong to engines. */
        engines: ".quicktex",
    },
    quarto: {
        extension: "quarto.quarto",
        logs: /(QuickTeX|Quarto)\.log$/,
        files: {
            "my paper.qmd":
                "---\ntitle: Paper\nformat:\n  pdf:\n    pdf-engine: pdflatex\n---\n\n## One {#sec-one}\n\nWords.\n\n{{< include part.qmd >}}\n\nLast.\n",
            "part.qmd": "Included words.\n",
            ".vscode/settings.json": '{ "quarto.render.renderOnSave": true }\n',
        },
        engines: ".quarto/overglyph/my-paper/.quicktex",
    },
};

async function run(code, name, { extension, logs, files, engines }) {
    console.log(`======== ${name}`);
    const data = fs.mkdtempSync(path.join(os.tmpdir(), "vsc"));
    const extensions = path.join(data, "extensions");
    const [cli] = resolveCliArgsFromVSCodeExecutablePath(code);
    const shell = process.platform === "win32";
    const install = ["--user-data-dir", data, "--extensions-dir", extensions, "--install-extension", extension];
    const done = spawnSync(shell ? `"${cli}"` : cli, install, { stdio: "inherit", shell });
    if (done.status !== 0) {
        throw new Error(`${extension} could not be installed`);
    }
    const folder = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), "quick tex "));
    for (const [file, text] of Object.entries(files)) {
        fs.mkdirSync(path.dirname(path.join(folder, file)), { recursive: true });
        fs.writeFileSync(path.join(folder, file), text);
    }
    const places = ["--user-data-dir", data, "--extensions-dir", extensions];
    await runTests({
        vscodeExecutablePath: code,
        extensionDevelopmentPath: path.resolve(__dirname, ".."),
        extensionTestsPath: path.join(__dirname, `${name}.js`),
        launchArgs: [folder, "--disable-workspace-trust", ...places, "--log", "xiaoxl.quicktex:debug"],
    }).finally(() => {
        const all = fs.readdirSync(path.join(data, "logs"), { recursive: true }).filter((file) => logs.test(file));
        for (const file of all) {
            console.log(`==== ${file}\n${fs.readFileSync(path.join(data, "logs", file), "utf8")}`);
        }
    });
    // Everything has ended with VS Code
    await new Promise((resolve) => setTimeout(resolve, 3000));
    const left = fs.readdirSync(path.join(folder, engines), { withFileTypes: true });
    const found = left.filter((entry) => entry.isDirectory()).map((entry) => entry.name);
    if (found.length > 0) {
        throw new Error(`engines left behind: ${found}`);
    }
    console.log("nothing left behind");
}

async function main() {
    const wanted = process.argv.length > 2 ? process.argv.slice(2) : Object.keys(SUITES);
    const code = await downloadAndUnzipVSCode();
    const failed = [];
    for (const name of wanted) {
        await run(code, name, SUITES[name]).catch((error) => {
            console.error(error);
            failed.push(name);
        });
    }
    if (failed.length > 0) {
        throw new Error(`failed: ${failed}`);
    }
}

main().catch((error) => {
    console.error(error);
    process.exit(1);
});
