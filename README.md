# Overglyph

A fast, lightweight desktop editor for LaTeX, Markdown and Quarto, written in Rust.

**Early development.** Windows is the main target; it also builds on Linux. The interface is available in English and Chinese.

## Features

- **LaTeX** – builds on save, lists errors, and completes commands, environments, references (with their numbers), citations and file names
- **Opens what you already built** – open a source file and its existing PDF or web page shows up next to it
- **PDF preview** – select text in the source or the PDF and the matching lines light up on the other side; search, copy, links and table of contents
- **Markdown** – instant preview with math
- **Quarto** – live web preview and PDF output, both synced with the source in both directions
- **Images** – paste a screenshot and it is saved into the project with the right syntax inserted
- **R and Python consoles** – run the current statement, selection or chunk with Ctrl+Enter in a built-in terminal; no Jupyter needed
- **Plots** – plots drawn in the consoles (base R, ggplot2, matplotlib) appear beside the text
- **Project environments** – finds the project's `.venv`, conda environment or `renv` and uses it for both the consoles and Quarto
- **Git** – commit, push, pull and review changes
- Tabs, split view, tabs that move into their own windows, project-wide search, autosave and crash recovery

## Install

Download the Windows zip from [Releases](https://github.com/xiaoxl/overglyph/releases), unzip it and run `Overglyph.exe`. The program is not signed, so Windows may show a warning the first time.

Overglyph uses the tools already on your computer:

| For | You need |
|---|---|
| LaTeX | TeX Live, or MiKTeX with Perl |
| Quarto | [Quarto](https://quarto.org) 2 (`q2`) or 1 |
| Git panel | Git |
| R console | R; [arf](https://github.com/eitsupi/arf) is used when installed |
| Python console | Python; IPython is used when installed |

## Build from source

```
cargo run --release -p overglyph -- <file or folder>
```

This needs Rust, plus the Visual Studio C++ build tools on Windows or `libwebkit2gtk-4.1-dev` on Linux.

## More

The [design document](docs/DESIGN.md) (in Chinese) covers the architecture and what is still missing.

Licensed under [Apache 2.0](LICENSE).
