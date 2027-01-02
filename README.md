# Overglyph

English | [简体中文](README.zh-CN.md)

**A fast, lightweight desktop editor that speeds up LaTeX without changing LaTeX.**

Overglyph reorganises how a LaTeX document is compiled, not LaTeX itself. It uses the TeX Live you already have, with the same engines and packages, and gives you a complete PDF with real page breaks. After the first build, most edits show up in the PDF in well under a second, while you type.

It also edits Markdown and Quarto, is written in Rust, and needs no plugins.

![Overglyph with a LaTeX document and its PDF](docs/images/overglyph.png)

> **Early development.** Windows is the main target; it also builds on Linux. The interface is available in English and Chinese.

## How it makes LaTeX faster

Every normal build starts from zero: start the engine, load every package, typeset every page, and often do it all again to get the numbers right. Most of that work is the same as last time. Overglyph keeps it:

- **Engines on standby.** An engine loads your preamble ahead of time and waits at `\begin{document}`. A second one waits just before the paragraph you are working on, with everything above it already typeset. A build only has to do the rest.
- **Numbers worked out first.** Section, equation and theorem numbers, cross-references and the table of contents are computed from the source before typesetting, so most edits need one pass instead of two or three.
- **Only the tools that are needed.** BibTeX, Biber and makeindex run only when their input has changed.
- **PDF updates while you type.** Unsaved text is typeset too. If a formula or environment is only half-written, the last good PDF stays and the line is marked.
- **When in doubt, `latexmk`.** The first build, and anything Overglyph is not sure about, goes through a normal `latexmk` build. Your source files are never modified.

Times for a 37-page document with theorems, `hyperref` and `cleveref`, using LuaLaTeX on a Windows test machine:

| | Time |
|---|---|
| `latexmk` after a small edit | 2.75 s |
| Overglyph, edit anywhere in the text | about 0.95 s |
| Overglyph, edit near where you were just working | 0.2–0.5 s |

LuaLaTeX, pdfLaTeX and XeLaTeX are all supported. The price is memory: the waiting engines take about 100 MB (pdfLaTeX) to 400 MB (XeLaTeX) for this document, and are closed after ten idle minutes. You can turn the whole thing off and build with plain `latexmk`.

The first build is as slow as usual, and changing the preamble means loading the packages again. The speed-up lives in a repository of its own, [WarmTeX](https://github.com/xiaoxl/warmtex), where the [design notes](https://github.com/xiaoxl/warmtex/blob/main/docs/latex.md) (in Chinese) have the details, limits and more measurements. Other editors can use it too: there is [an extension for VS Code](https://github.com/xiaoxl/warmtex-vscode).

### Quarto PDFs too

Quarto uses LaTeX to make PDFs, so Overglyph hands that step to the same waiting engines. Quarto itself is not modified. The PDF also updates while you type. With Quarto 2 (`q2`) this includes documents with R and Python code, which is not run again if only the text has changed; with Quarto 1 it is for documents without code.

## Other features

- **PDF and source in sync** – select text on either side and the matching lines light up on the other; search, copy, links and table of contents
- **LaTeX editing** – completes commands, environments, citations, file names and references, with their real numbers; errors are underlined in the text
- **One TikZ picture at a time** – preview just the picture you are drawing; it updates in about 0.1 s (`Ctrl+Alt+I`)
- **Markdown** – instant preview with math
- **Quarto** – live web preview and PDF, both in sync with the source
- **R and Python consoles** – run the current statement, selection or chunk with `Ctrl+Enter`; no Jupyter needed. Plots appear beside the text
- **Project environments** – finds the project's `.venv`, conda environment or `renv` and uses it for the consoles and Quarto alike
- **Images** – paste a screenshot and it is saved into the project with the right syntax inserted; where it goes and what it is called can be changed
- **Git** – clone, commit, push and pull; create, switch, merge and delete branches; review changes; compare a file with any earlier version and bring it back; changed lines are marked beside the line numbers
- **Two sides kept apart** – source files on the left, previews on the right; each side can be split, and tabs move into their own windows
- Command palette, project-wide search, a terminal, autosave and crash recovery

## Performance

Measured on Linux with 4 cores at 2.3 GHz and no graphics card, so drawing is slower and takes more memory than on a normal PC. The document has 37 pages (90 KB) and is typeset with LuaLaTeX; text is added on page 2, where nearly everything after it has to be typeset again.

| | Time |
|---|---|
| Starting, until the window is drawn | 0.2 s |
| Typing, from the key to the next picture, while the PDF is being updated | 20 ms, 95% under 37 ms |
| `latexmk` alone, after a small edit | 1.4–1.8 s |
| Save, until the new PDF is on screen | 0.7–1.0 s |
| Type without saving, until the new PDF is on screen, including the 0.3 s it waits for a pause | 1.0–1.3 s |
| Completion in a 286 KB document, in a project with 2,000 files | 3–7 ms |
| Outline of the same document | 1 ms |

Overglyph itself takes about 270 MB of memory there, and 320 MB with the PDF open. Engines are extra.

## Install

### 1. Install the tools you need

Overglyph uses the tools already on your computer, so install only what you plan to use:

| For | You need |
|---|---|
| LaTeX | [TeX Live](https://tug.org/texlive/) (recommended), or MiKTeX with Perl |
| Quarto | [Quarto](https://quarto.org) 2 (`q2`) or 1; PDF output also needs TeX |
| Git panel | [Git](https://git-scm.com) |
| R console | R; [arf](https://github.com/eitsupi/arf) is used when installed |
| Python console | Python; IPython is used when installed |

Markdown works without any of them.

### 2. Install Overglyph

**Windows:** download the zip from [Releases](https://github.com/xiaoxl/overglyph/releases), unzip it anywhere and run `Overglyph.exe`. There is no installer. The program is not signed, so Windows may show a warning the first time; choose **More info → Run anyway**. Later versions can be installed from inside: open **File → Check for Updates…** and press the button. It downloads the new version, replaces the old one and restarts with your files. Overglyph only goes online to look when you ask it to.

**Linux:** there is no ready-made package yet. Build it from source:

```
sudo apt install libwebkit2gtk-4.1-dev
git clone https://github.com/xiaoxl/overglyph
cd overglyph
cargo run --release -p overglyph
```

This needs [Rust](https://rustup.rs); `rustup` picks the right version. The same `cargo` command works on Windows with the Visual Studio C++ build tools installed.

### 3. Check that the tools were found

Open **File → Check Tools…**. It lists what Overglyph found and where. If something is missing or you have several versions, choose the right one there; if you have both q2 and Quarto 1, you can also settle on one. In a terminal, `overglyph-cli tools` shows the same list.

## Use

### 1. Get fast LaTeX builds

The speed-up is on by default; there is nothing to add to your document.

1. **Open the project folder** with **File → Open Folder…** and choose **Trust** when asked. Building runs code from the folder, so nothing is built in a folder you don't trust. To try it out, use the [`demo`](demo) folder.
2. **Build once.** Open a `.tex` file and press `Ctrl+S`. This first build runs `latexmk` and takes as long as usual. The PDF appears on the right, and all build files go into `out/`.
3. **Keep writing.** From now on engines are waiting. Pause for about 0.3 seconds and the PDF updates, without saving, and moves to the place you are editing.
4. **Press `Ctrl+S` when you want the complete result.** It also updates the bibliography and index, and is fast too.

To get the most out of it:

- **Changes near each other are fastest**, because the pages above are already typeset.
- **Drawing with TikZ:** put the cursor in the picture and press `Ctrl+Alt+I`. While you work on the picture, only that picture is typeset, in a tab of its own; the document follows when the cursor leaves it.
- **Changing the preamble is slower**: the packages have to be loaded again. Add packages and macros in one go when you can.
- **Engine:** LuaLaTeX is the default. To use another one, put `% !TEX program = pdflatex` (or `xelatex`) at the top of the main file. A `latexmkrc` that sets the engine, the output folder, the main file, `TEXINPUTS` or `-shell-escape` is followed too, without losing the speed-up; if it does anything more, builds still work but go through `latexmk` every time.
- **Several documents in one folder:** Overglyph builds the one you are editing. To fix the main file, click **Project** at the bottom right.
- **Less automatic:** the **Build** menu offers **Build While Typing**, **Build on Save Only** and **Build Manually**. To turn the speed-up off and always run `latexmk`, turn off **Speed up LaTeX** in **File → Settings…**.
- **Less memory:** every engine that waits in the background has its own setting. `latex_standby_edit` is the one near the place you are editing, `latex_standby_save` the one kept for `Ctrl+S` while the computer is busy, `latex_standby_picture` the one for a picture previewed on its own, and `latex_standby_minutes` is how long an unused engine waits before it ends.

### 2. Arrange the two sides and split windows

The window has two sides that are **kept strictly apart**: source files on the left, previews (PDF, web page, Markdown, Git changes) on the right. A preview never covers your text, and a file you open never replaces the preview. Tabs can't be dragged to the other side.

- **The preview follows you.** Switch to another file and the right side switches to its PDF or web page. If it has none, the right side stays as it is.
- **Split a side:** right-click a tab to move it right or down, or drag it to an edge. `Ctrl+\` moves the current tab to the right.
- **Use a second screen:** drag a tab out of the window, or right-click it and choose **Move to New Window**. The PDF keeps updating there. Windows stay separate in the same way: an editor window takes only files, a preview window only previews.
- **Bring it back:** drag the tab back, or use **Move Back to Main Window** at the right end of its tab bar. Overglyph remembers the separate windows of each project.
- **Find the same place on the other side:** select text in the source or the PDF and the matching lines light up. `Ctrl+Alt+J` jumps to the cursor's place in the PDF.

### 3. Write Quarto and Markdown

- Open a `.qmd` file and save it to get a web preview. For a PDF, choose **Build → Render as PDF** (`Ctrl+Shift+B`). While that PDF is open, it updates as you type (with Quarto 1, only if there is no code in the document); after changing code or settings, press `Ctrl+S`.
- Open a `.md` file and press `Ctrl+Shift+V` for the preview.

### 4. Run R and Python

Put the cursor on a statement or select some code and press `Ctrl+Enter`. The console opens by itself. The project's own environment is used when there is one; to choose another, click **Environment** at the bottom right.

### Useful shortcuts

| Shortcut | Does |
|---|---|
| `Ctrl+Shift+P` | Find any command by typing |
| `Ctrl+S` | Save and build |
| `Ctrl+Shift+B` | Render Quarto as PDF |
| `Ctrl+Alt+J` | Show the cursor's place in the PDF |
| `Ctrl+Alt+I` | Preview the TikZ picture at the cursor |
| `Ctrl+Shift+M` | Show errors and warnings |
| `Ctrl+Enter` / `Ctrl+Shift+Enter` | Run the statement or selection / the whole chunk or file |
| `Ctrl+/` | Comment or uncomment |
| `Ctrl+Shift+F` | Search the whole project |
| `Ctrl+Shift+G` | Git panel |
| `` Ctrl+` `` | Terminal |
| `Ctrl+,` | Settings |

### If something goes wrong

- **No build starts:** the folder may not be trusted: press `Ctrl+Alt+B` and choose **Trust**. Or TeX was not found: see **File → Check Tools…**. The status bar says why.
- **The PDF stays on an older version:** something is half-written or has a new error. The status bar names the line.
- **Builds are slow:** use **Build → Copy Build Report** and paste the text into an [issue](https://github.com/xiaoxl/overglyph/issues). It contains file locations and TeX messages, which can quote the line with an error, so check it before posting.

## Development

Run the tests with `cargo test --workspace`. Tests that need TeX, Quarto, R or Python are skipped when it is not installed.

The [development guide](docs/DEVELOPMENT.md) (in Chinese) explains where things are, how to test and release, and how to work on Overglyph and WarmTeX together.

## More

The [design document](docs/DESIGN.md) (in Chinese) covers the architecture and what is still missing. Bug reports are welcome in [Issues](https://github.com/xiaoxl/overglyph/issues), in English or Chinese.

Related projects: [tex-fast-recompile](https://github.com/user202729/tex-fast-recompile) also keeps an engine waiting after the preamble, and [TeXpresso](https://github.com/let-def/texpresso) gets truly incremental typesetting from a modified XeTeX-based engine.

## Acknowledgements

Overglyph is developed with the help of [Claude Code](https://claude.com/claude-code), Anthropic's AI coding tool, which wrote much of the code, tests and documentation under the direction of the maintainer.

## License

[Apache 2.0](LICENSE). See [NOTICE](NOTICE) for code adapted from other projects.
