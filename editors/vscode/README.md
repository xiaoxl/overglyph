# QuickTeX

Builds LaTeX fast, and updates the PDF while you type. It uses the TeX you have installed and changes neither LaTeX nor your packages: between builds, a LaTeX engine has your packages loaded already and waits for the text. When something can't be done this way, `latexmk` does it, so the result is the same as always.

This is an early version.

## How to use it

1. Install TeX (TeX Live or TinyTeX, with `latexmk`).
2. Open a `.tex` file in a folder you trust and save it. The first build is as slow as usual.
3. Run **QuickTeX: View PDF** from the command palette, or click **TeX** in the status bar.
4. Keep writing. The PDF follows shortly after each pause, without saving. While something is half-written, such as an open `$`, the last PDF stays.

The status bar shows how long it took, and when you point at it, why something was not fast.

## The PDF window

- **From the text to the PDF:** lines you select stay marked in the PDF. `Ctrl+Alt+J` shows the line with the cursor.
- **From the PDF to the text:** double-click or `Ctrl`+click a place to open the file there. Drag over text to mark its lines in the source; `Ctrl+C` copies it.
- **Looking around:** `Ctrl`+wheel zooms, the left and right arrow keys turn the page, and `0` fits the width again. Buttons appear while the mouse moves.
- **Searching and contents:** `Ctrl+F` searches the PDF, `Enter` and `Shift+Enter` go to the next and previous match. `☰` opens the table of contents if the PDF has one (with `hyperref`, for example).
- **Dark pages:** in a dark theme the pages are dark too, and photos stay as they are. `☾` turns this off.

While you type, the PDF follows the place where you are writing, until you scroll it yourself.

## Together with LaTeX Workshop

If you have [LaTeX Workshop](https://marketplace.visualstudio.com/items?itemName=James-Yu.latex-workshop), its features are used instead of ours: QuickTeX builds, and LaTeX Workshop shows the PDF, jumps between text and PDF, and completes commands. So that nothing is built twice, its automatic builds are off while QuickTeX is installed, unless you have set `latex-workshop.latex.autoBuild.run` yourself. Results go where LaTeX Workshop expects them.

To use our PDF window anyway, set `quicktex.pdfWindow` to `quicktex`. `Ctrl+Alt+J` still belongs to LaTeX Workshop then; ours is `Shift+Alt+J`.

## Together with Quarto

The [Quarto extension](https://marketplace.visualstudio.com/items?itemName=quarto.quarto) works as always: preview a `.qmd` as PDF with it, or run `quarto preview` in a terminal. QuickTeX does the LaTeX part with its waiting engines. Use a terminal that was opened after QuickTeX was installed.

For marks and jumps between the PDF and the `.qmd`, including files it includes, run **QuickTeX: View PDF** while the `.qmd` is open. Keep Quarto's own preview open too, because Quarto renders again only while it is.

Once Quarto has rendered a document, that window also follows what you type, without saving. This takes a few seconds, most of which Quarto needs to convert the document. Documents with code, and changes to the settings at the top, need to be rendered. To turn it off, set `quicktex.live` to `false`.

This works by putting stand-ins for `pdflatex`, `lualatex` and `xelatex` first in the `PATH` of VS Code's terminals, if you use Quarto. They only do something when Quarto starts them; if you run `pdflatex` yourself, you get the real one. It doesn't work with the TinyTeX that Quarto installs itself, because Quarto doesn't look in `PATH` then. To turn it off, set `quicktex.quarto` to `false`.

## What it needs

Each waiting engine needs about as much memory as a LaTeX run. They end after ten minutes without use and when VS Code closes, and every one of them can be turned off in the settings. Nothing is built just because a file is open, and nothing at all in a folder you don't trust.

It keeps its own files in a hidden folder named `.quicktex` in the output folder. You can delete it at any time.
