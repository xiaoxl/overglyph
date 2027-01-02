# Overglyph

[English](README.md) | 简体中文

**又快又轻的桌面编辑器：不改动 LaTeX，也能让 LaTeX 快起来。**

Overglyph 改的是 LaTeX 文档的编译流程，不是 LaTeX 本身。它用你电脑上已有的 TeX Live，引擎和宏包都不变，得到的是完整的 PDF，分页也是真的。第一次编译以后，大多数修改不到一秒就能在 PDF 里看到，而且是边写边更新。

它也能编辑 Markdown 和 Quarto，用 Rust 编写，不需要装插件。

![在 Overglyph 里编辑 LaTeX，旁边是 PDF](docs/images/overglyph.png)

> **还在早期开发阶段。** 主要支持 Windows，也可以在 Linux 上编译运行。界面有中文和英文。

## 怎么让 LaTeX 变快

平常每次编译都从零开始：启动引擎，读一遍所有宏包，排每一页，往往还要再来一两遍才能把编号排对。其中大部分工作和上次一模一样。Overglyph 把它们留了下来：

- **引擎提前准备好。** 一个引擎先读完导言区，停在 `\begin{document}` 等着；另一个停在你正在写的那一段前面，前面的内容已经排好。编译时只做剩下的部分。
- **编号提前算好。** 章节、公式、定理的编号，交叉引用和目录，排版以前就从源文件里算出来，所以大多数修改只排一遍，不用两三遍。
- **只运行需要的程序。** BibTeX、Biber、makeindex 读的内容变了，才运行它们。
- **PDF 边写边更新。** 没有保存的内容也会排出来。公式或环境只写了一半时，留着上一份好的 PDF，并标出那一行。
- **拿不准就用 `latexmk`。** 第一次编译，以及任何没有把握的情况，都交给 `latexmk` 正常编译。你的源文件不会被改动。

一份 37 页的文档，有定理、`hyperref` 和 `cleveref`，在 Windows 测试机上用 LuaLaTeX 编译：

| | 用时 |
|---|---|
| 改几个字以后用 `latexmk` | 2.75 秒 |
| Overglyph，改正文的任何地方 | 约 0.95 秒 |
| Overglyph，改刚才正在写的地方附近 | 0.2–0.5 秒 |

LuaLaTeX、pdfLaTeX 和 XeLaTeX 都支持。代价是内存：同一份文档，等着的引擎要占约 100 MB（pdfLaTeX）到 400 MB（XeLaTeX），十分钟不用就会关掉。也可以把加速整个关掉，只用 `latexmk`。

第一次编译和平常一样慢；改了导言区，要重新读一遍宏包。加速的部分在单独的仓库 [WarmTeX](https://github.com/xiaoxl/warmtex) 里，细节、限制和更多数据见那里的[设计说明](https://github.com/xiaoxl/warmtex/blob/main/docs/latex.md)。别的编辑器也能用它：已经有 [VS Code 插件](https://github.com/xiaoxl/warmtex-vscode)。

### Quarto 的 PDF 也一样

Quarto 用 LaTeX 生成 PDF，Overglyph 把这一步交给同样等着的引擎，不用改动 Quarto。PDF 也能边写边更新。用 Quarto 2（`q2`）时，有 R 和 Python 代码的文档也可以，只改了文字就不会重新运行代码；用 Quarto 1 时，只限没有代码的文档。

## 其他功能

- **PDF 和源码对应** – 在任何一边选中文字，另一边对应的行就会亮起来；还有搜索、复制、链接和目录
- **LaTeX 编辑** – 补全命令、环境、文献、文件名和交叉引用，引用会显示真实的编号；错误直接标在正文里
- **单独预览一张 TikZ 图** – 只排正在画的这张，约 0.1 秒更新（`Ctrl+Alt+I`）
- **Markdown** – 即时预览，支持数学公式
- **Quarto** – 网页实时预览和 PDF，都和源码对应
- **R 和 Python 控制台** – 用 `Ctrl+Enter` 运行当前语句、选中的代码或代码块，不需要 Jupyter；画的图显示在正文旁边
- **项目环境** – 自动找到项目的 `.venv`、conda 环境或 `renv`，控制台和 Quarto 用的是同一个
- **图片** – 粘贴截图，自动存进项目并写好插入的代码；放在哪里、叫什么都可以设置
- **Git** – 克隆、提交、推送、拉取；新建、切换、合并和删除分支；查看改动；和文件以前的任何版本对比，也可以恢复；行号旁边标出改过的行
- **两边分开** – 左边放源文件，右边放预览；每一边都可以再拆分，标签页能拆成单独的窗口
- 命令面板、整个项目搜索、终端、自动保存和崩溃恢复

## 性能

在 Linux 上测的：4 核、2.3 GHz，没有显卡，所以画面比普通电脑慢，占的内存也更多。文档有 37 页（90 KB），用 LuaLaTeX 排；字加在第 2 页，后面几乎全部要重排。

| | 时间 |
|---|---|
| 启动，到窗口画出来 | 0.2 秒 |
| 打字，从按键到下一次画面，同时在更新 PDF | 20 毫秒，95% 在 37 毫秒以内 |
| 只用 `latexmk`，改一点以后 | 1.4–1.8 秒 |
| 保存，到屏幕上是新的 PDF | 0.7–1.0 秒 |
| 打字不保存，到屏幕上是新的 PDF，包括等停顿的 0.3 秒 | 1.0–1.3 秒 |
| 补全：286 KB 的文档，项目里有 2000 个文件 | 3–7 毫秒 |
| 同一份文档的大纲 | 1 毫秒 |

Overglyph 自己在那里占约 270 MB 内存，打开 PDF 后 320 MB。引擎另算。

## 安装

### 1. 装好要用的工具

Overglyph 使用你电脑上已有的工具，用到什么装什么就行：

| 用途 | 需要 |
|---|---|
| LaTeX | [TeX Live](https://tug.org/texlive/)（推荐），或者 MiKTeX 加 Perl |
| Quarto | [Quarto](https://quarto.org) 2（`q2`）或 1；生成 PDF 还需要 TeX |
| Git 面板 | [Git](https://git-scm.com) |
| R 控制台 | R；装了 [arf](https://github.com/eitsupi/arf) 就用它 |
| Python 控制台 | Python；装了 IPython 就用它 |

只写 Markdown 的话，都不用装。

### 2. 安装 Overglyph

**Windows：** 从 [Releases](https://github.com/xiaoxl/overglyph/releases) 下载 zip，解压到任何地方，运行 `Overglyph.exe`，不需要安装。程序没有签名，第一次运行时 Windows 可能会提醒，点“更多信息 → 仍要运行”。以后升级在程序里就能完成：打开“文件 → 检查更新…”，点一下按钮，它会下载新版本、换掉旧的，然后重启并打开原来的文件。只有你点了才会联网查看。

**Linux：** 还没有现成的安装包，需要自己编译：

```
sudo apt install libwebkit2gtk-4.1-dev
git clone https://github.com/xiaoxl/overglyph
cd overglyph
cargo run --release -p overglyph
```

需要先装 [Rust](https://rustup.rs)，`rustup` 会自动选对版本。Windows 上装好 Visual Studio 的 C++ 生成工具以后，也可以用同样的 `cargo` 命令编译。

### 3. 看看工具找到没有

打开“文件 → 检查工具…”，里面列出找到了哪些工具、在什么位置。没找到，或者装了好几个版本，可以在这里指定。同时装了 q2 和 Quarto 1 时，也可以只用其中一个。在终端里运行 `overglyph-cli tools`，看到的是同一份。

## 使用

### 1. 用上 LaTeX 加速

加速默认打开，文档里不用加任何东西。

1. **打开项目文件夹**：“文件 → 打开文件夹…”，问到时选“信任”。编译会运行文件夹里的代码，所以没有信任的文件夹不会编译。想先试一试，可以打开 [`demo`](demo) 文件夹。
2. **先编译一次**：打开一个 `.tex` 文件，按 `Ctrl+S`。第一次用的是 `latexmk`，和平常一样慢。PDF 显示在右边，编译产生的文件都放在 `out/` 里。
3. **接着写**：从这时起，引擎就在等着了。停下约 0.3 秒，PDF 就会更新，不用保存，并且自动翻到你正在写的地方。
4. **要完整的结果时按 `Ctrl+S`**：参考文献和索引也会一起更新，同样很快。

想要更快，可以注意这几点：

- **改的地方离得近时最快**，因为前面的页都已经排好了。
- **画 TikZ 图**：把光标放在图里，按 `Ctrl+Alt+I`。改图的时候只排这一张，显示在单独的标签里；光标离开以后，整篇再跟上。
- **改导言区会慢一些**，宏包要重新读一遍。要加的宏包和命令，尽量一次加完。
- **引擎**：默认用 LuaLaTeX。要换别的，在主文件开头写 `% !TEX program = pdflatex`（或 `xelatex`）。`latexmkrc` 里指定的引擎、输出文件夹、主文件、`TEXINPUTS` 和 `-shell-escape` 也会照用，加速照常；里面还有别的设置时照样能编译，只是每次都由 `latexmk` 来做。
- **一个文件夹里有几份文档**：编译的是你正在写的那一份。要固定主文件，点右下角的“项目”。
- **不想这么自动**：在“编译”菜单里选“边写边编译”“只在保存时编译”或“手动编译”。要关掉加速，每次都用 `latexmk`，在“文件 → 设置…”里关掉“LaTeX 加速”。
- **想少占内存**：在后台等着的引擎，每个都有自己的设置。`latex_standby_edit` 是停在正在改的地方前面的，`latex_standby_save` 是电脑忙时留给 `Ctrl+S` 的，`latex_standby_picture` 是单独预览图用的，`latex_standby_minutes` 是多少分钟没用到就结束。

### 2. 两边分开，拆分窗口

窗口分成**严格分开的两边**：左边只放源文件，右边只放预览（PDF、网页、Markdown 预览和 Git 改动）。预览不会盖住正文，打开文件也不会顶掉预览，标签也拖不到另一边。

- **预览跟着你走**：换到另一个文件，右边就换成它的 PDF 或网页；它没有预览时，右边保持原样。
- **在一边里面再拆分**：右键点标签，把它移到右边或下边，或者直接拖到边缘。`Ctrl+\` 把当前标签移到右边。
- **用第二个屏幕**：把标签拖到窗口外面，或者右键选“移到新窗口”，PDF 在那里照样更新。拆出来的窗口同样分开：编辑窗口只放文件，预览窗口只放预览。
- **放回来**：把标签拖回来，或者点它标签栏右边的“放回主窗口”。每个项目拆出来的窗口都会记住，下次打开时恢复。
- **在另一边找到同一处**：在源码或 PDF 里选中文字，另一边对应的行会亮起来。按 `Ctrl+Alt+J` 跳到光标在 PDF 里的位置。

### 3. 写 Quarto 和 Markdown

- 打开 `.qmd` 文件，保存后就有网页预览。要 PDF，选“编译 → 渲染成 PDF”（`Ctrl+Shift+B`）。这份 PDF 开着时会边写边更新（用 Quarto 1 时，只限没有代码的文档）；改了代码或设置以后，按 `Ctrl+S`。
- 打开 `.md` 文件，按 `Ctrl+Shift+V` 显示预览。

### 4. 运行 R 和 Python

把光标放在一条语句上，或者选中一段代码，按 `Ctrl+Enter`，控制台会自动打开。项目有自己的环境时就用它；要换别的，点右下角的“环境”。

### 常用快捷键

| 快捷键 | 作用 |
|---|---|
| `Ctrl+Shift+P` | 打几个字找到任何命令 |
| `Ctrl+S` | 保存并编译 |
| `Ctrl+Shift+B` | 把 Quarto 渲染成 PDF |
| `Ctrl+Alt+J` | 显示光标在 PDF 里的位置 |
| `Ctrl+Alt+I` | 单独预览光标处的 TikZ 图 |
| `Ctrl+Shift+M` | 显示错误和警告 |
| `Ctrl+Enter` / `Ctrl+Shift+Enter` | 运行当前语句或选中的代码 / 整块或整个文件 |
| `Ctrl+/` | 注释或取消注释 |
| `Ctrl+Shift+F` | 在整个项目里搜索 |
| `Ctrl+Shift+G` | Git 面板 |
| `` Ctrl+` `` | 终端 |
| `Ctrl+,` | 设置 |

### 遇到问题

- **没有开始编译：** 可能是没有信任这个文件夹，按 `Ctrl+Alt+B` 再选“信任”；也可能是没有找到 TeX，看“文件 → 检查工具…”。状态栏会说明原因。
- **PDF 停在旧的样子：** 有内容只写了一半，或者有新的错误。状态栏会写明是哪一行。
- **编译很慢：** 用“编译 → 复制编译记录”，把内容贴到 [Issues](https://github.com/xiaoxl/overglyph/issues) 里。里面有文件的位置和 TeX 的报错，报错可能会引用出错的那一行，贴出来以前先看一眼。

## 开发

运行测试用 `cargo test --workspace`。没有安装 TeX、Quarto、R 或 Python 时，相关的测试会跳过。

[开发说明](docs/DEVELOPMENT.md)写着东西都在哪里、怎么测试和发布、怎么和 WarmTeX 一起改。

## 更多

[设计文档](docs/DESIGN.md)写了程序的结构和还没有做的部分。遇到问题欢迎在 [Issues](https://github.com/xiaoxl/overglyph/issues) 里反馈，中文英文都可以。

相关项目：[tex-fast-recompile](https://github.com/user202729/tex-fast-recompile) 也让引擎读完导言区等着；[TeXpresso](https://github.com/let-def/texpresso) 用改过的引擎（基于 XeTeX）做到了真正的增量排版。

## 致谢

Overglyph 在 [Claude Code](https://claude.com/claude-code)（Anthropic 的 AI 编程工具）的协助下开发：大部分代码、测试和文档由它编写，方向和取舍由维护者决定。

## 许可证

[Apache 2.0](LICENSE)。改自其他项目的代码见 [NOTICE](NOTICE)。
