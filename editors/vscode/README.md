# QuickTeX

Builds LaTeX fast, and updates the PDF while you type. It uses the TeX you have installed and changes neither LaTeX nor your packages: between builds, a LaTeX engine has your packages loaded already and waits for the text. When something can't be done this way, `latexmk` does it, so the result is the same as always.

This is an early version.

## How to use it

1. Install TeX (TeX Live or TinyTeX, with `latexmk`) and [LaTeX Workshop](https://marketplace.visualstudio.com/items?itemName=James-Yu.latex-workshop), which shows the PDF.
2. Open a `.tex` file in a folder you trust and save it. The first build is as slow as usual.
3. Run **QuickTeX: View PDF** from the command palette, or click **TeX** in the status bar.
4. Keep writing. The PDF follows shortly after each pause, without saving. While something is half-written, such as an open `$`, the last PDF stays.

The status bar shows how long it took, and when you point at it, why something was not fast.

## Together with LaTeX Workshop

QuickTeX builds; LaTeX Workshop shows the PDF, jumps between text and PDF, and completes commands. So that nothing is built twice, its automatic builds are off while QuickTeX is installed, unless you have set `latex-workshop.latex.autoBuild.run` yourself. Results go where LaTeX Workshop expects them.

QuickTeX also works alone; the PDF then opens in your usual PDF program.

## What it needs

Each waiting engine needs about as much memory as a LaTeX run. They end after ten minutes without use and when VS Code closes, and every one of them can be turned off in the settings. Nothing is built just because a file is open, and nothing at all in a folder you don't trust.

It keeps its own files in a hidden folder named `.quicktex` in the output folder. You can delete it at any time.
