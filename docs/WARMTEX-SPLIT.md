# 把 LaTeX 加速和 PDF 拆成独立模块：方案

状态：前三步做完了，第 4 步等发布前再做。加速本身怎么做见 [WARMTEX.md](WARMTEX.md)，这里只说怎么拆、别的编辑器怎么接。

## 1. 目标

- 在 VS Code 里装一个插件就能用上加速和边写边更新。**只做 VS Code**，别的编辑器以后有需要再说。
- 仍然用本机的 TeX，不改 LaTeX，拿不准就退回 `latexmk`，结果和正常编译一样。
- Overglyph 自己也用同一份，不留两套。

`warmtex` 不做：PDF 阅读器、补全和语法检查（`texlab` 已经有）、编辑器界面、自带 TeX。

## 2. 现在缺什么

`crates/warmtex` 已经不依赖界面，难的部分（引擎待命、编号提前算、退回 `latexmk`、没存盘的也排）都在里面。开始时差四样：

| 缺的 | 现在在哪里 | 怎么办 |
|---|---|---|
| **什么时候编译**：停下多久才排、编译中又改了怎么办、机器忙时休息多久、没有旧结果时先编译一次 | 写在 Overglyph 的界面里（`workspace/build.rs`、`wait.rs`） | 搬出来，做成“调度”层。**工作量主要在这里** |
| **独立运行的程序**：插件是 TypeScript，用不了 Rust 库 | 没有 | 做一个，插件启动它，用 JSON 说话 |
| **找 TeX、启动程序、调优先级** | `crates/host`，其中混着 Overglyph 自己的东西（状态文件、升级、q2） | 已经分成 `crates/runner`；TeX 的位置改成由调用的人给，不给就用 `PATH` |
| **输出放在 `.tex` 旁边** | 我们默认放 `out/`，多数编辑器放在旁边 | 见第 6 节 |

## 3. 整体结构

```
  VS Code 插件（TypeScript，很薄）
            |  标准输入输出，一行一个 JSON
  独立程序 warmtex serve          Rust 程序（Overglyph、Quarto）
            \                        /
             调度：收改动，决定何时编译
                        |
        核心：Session（现在的 crates/warmtex）
                        |
           本机的 TeX、latexmk、Biber ……
```

Overglyph 也用同一个调度层，所以两边行为一致。

**先保证 Overglyph 自己最快、效果最好，再考虑给别人用。** Overglyph 直接调用库，不经过独立程序，不多一层开销。两边的需要有冲突时，以 Overglyph 为准。动到共用部分的改动，都要和改之前比过，确认没有变慢。第 2、3 步比过（Linux，30 节的论文，改靠后的一段，中位数）：

| | 改之前 | 改之后 |
|---|---|---|
| pdfLaTeX，打字 / 保存 | 150 / 151 毫秒 | 151 / 154 毫秒 |
| LuaLaTeX，打字 / 保存 | 122 / 418 毫秒 | 122 / 376 毫秒 |

**不用 LSP**：只有一个编辑器时，它多一套规矩，却只用得上一小部分。速度和负荷上没有差别。以后编辑器多了，可以在独立程序上再加一个入口，前面做的都不用改。

## 4. 接口

分两块，界面和独立程序都用：

- **`queue::Queue`** 决定什么时候做什么：打字停多久才排、保存怎么插队、机器忙时休息多久、没有旧结果时先编译一次。它不开线程，也不启动程序，只回答“现在能不能做、接着做什么”，所以界面可以用自己的任务来驱动，独立程序用线程来驱动。Quarto 也走同一个队伍。
- **`Session`** 管一份文档的引擎：准备好了没有、能不能边写边更新（`refuses`）、排没存盘的内容、编译保存了的。

独立程序把两块合在一起，对外只有几个动作：内容改了、保存了、用户要求编译、停下、换设置。结果用事件告诉外面：开始、在等什么、有结果、写到一半没有排、不能加速（为什么）。

独立程序是 `crates/warmtex-cli`，编译出来叫 `warmtex`：

- `warmtex serve`：标准输入输出，一行一个 JSON。全部消息和设置写在 `src/message.rs` 里，这里只举几个：

```json
{"settings":{"engine":"lualatex","out":".","live":true}}
{"changed":{"path":"/d/main.tex","root":"/d","text":"…"}}
{"saved":{"path":"/d/main.tex","root":"/d"}}
{"event":"result","main":"/d/main.tex","live":true,"ok":true,"last":true,"pdf":"/d/main.pdf","problems":[],"seconds":0.06,"why":null}
{"event":"held","file":"/d/main.tex","line":12,"open":"$"}
{"event":"off","why":"settings","file":"/d/latexmkrc","line":3}
```

- `warmtex doctor 文件`：找到了哪些 TeX 程序，这份文档能不能加速，不能的话是哪一行的原因。

几条规矩：

- 编辑器只说用户在写哪个文件，主文件和引擎由它找（`warmtex::target`，和 Overglyph 用的是同一份）；编辑器也可以用 `main` 直接指定。
- 用户保存或要求编译过一次以后才边写边更新；自动保存的不编译。
- 最多给两份文档留着引擎，再多就结束最久没用的。
- 输入一关闭，它和所有引擎就都结束，不留程序，也不留引擎的文件夹。
- 改动发整份文字就够快：316 KB 的文档，从发出到收到结果，除了停顿的 0.3 秒和排版本身，只多 2 毫秒。程序自己占 33 MB 内存（Linux）。

## 5. VS Code 插件

和 LaTeX Workshop 分工，不改它的代码（和 10.21.1 一起实测过）：

**他们有的功能就用他们的，我们不重复做，也尽量不动他们。** 装了它时，PDF 窗口、跳转和高亮都用它的；没装时才用我们的（见第 9 节）。碰到他们的只有两处：自动编译的默认值，和编译完请他们刷新 PDF。

| 我们的插件 | LaTeX Workshop |
|---|---|
| 编译：保存、边写边更新 | 补全、悬停预览、大纲 |
| 标出错误，状态栏显示在做什么、为什么没有加速 | 显示 PDF，正反向跳转 |

- **不编译两次**：用 `configurationDefaults` 把它的 `latex.autoBuild.run` 默认改成 `never`。用户自己设过的不动，这时提醒一次；卸载我们的插件就恢复。
- **打开的一定是刚编译的那份 PDF**：用它的 PDF 标签页直接打开指定的文件，不经过它自己找主文件那一步。
- **PDF 马上刷新**：它自己发现 PDF 变了要等 0.25 到 0.5 秒；编译完调用它的命令 `latex-workshop.refresh-viewer` 就不用等。
- **输出位置**：默认读它的 `latex.outDir`，两边用同一份 PDF。
- 它没有给别的插件用的接口，也不说自己认为哪个是主文件，所以主文件由我们找，也可以在设置里指定。
- 没装 LaTeX Workshop 也能编译，用 SumatraPDF 这类程序看 PDF。
- 遵守 VS Code 的“受信任的工作区”：不受信任时什么都不运行。
- 每个等着的引擎都有设置，和 Overglyph 一样。

## 6. 要先解决的问题

1. **输出放在 `.tex` 旁边**。**已经做了**：结果放在旁边，我们自己的文件都在一个隐藏文件夹 `.warmtex/` 里，用户的别的文件不读也不动。细节见 [WARMTEX.md](WARMTEX.md) 第 4 节。
2. **两个程序同时编译一份文档**。**已经做了**：只有一个留着引擎，写文件时互相等，前一个不用了，后一个接手。LaTeX Workshop 自己调用的 `latexmk` 不认这把锁，所以要提醒用户关掉它的自动编译。
3. **安全**。LaTeX 和 `latexmkrc` 都能运行程序。规则和各编辑器现在的 `latexmk` 一样，不多给权限：`-shell-escape` 只在用户写明时才有；没存盘的内容里有会运行程序的，不排，等保存。插件打开文件时**什么都不编译**，用户保存或要求编译过一次以后才边写边更新。
4. **全局的状态**。TeX 的位置**已经**改成每份文档各自指定（`Job::with_path`）。是否在打字、优先级仍是整个程序一份：人一次只在一个地方打字，分开没有好处。运行记录也是一份，每条写明是哪份文档。
5. **提示的文字**：核心只给代号和英文，翻译由编辑器管。

## 7. 放在哪里

新仓库，Apache-2.0，里面：

| crate | 内容 |
|---|---|
| `warmtex`（库） | 现在的核心，加上调度层和启动程序的部分 |
| `warmtex-cli`（程序） | `serve`，以及 `doctor`（检查 TeX 找到没有、为什么没有加速） |
| `editors/vscode` | VS Code 插件 |

发布：插件按系统分开打包，里面带着程序，用户只装插件。先做 Windows，再做 macOS 和 Linux。Overglyph 引用它的某个固定版本，编译时由 Cargo 下载并编译进去，代码始终只有一份。

以后怎么同步：

1. 改加速模块时，用 Cargo 的 `[patch]` 让 Overglyph 临时用本机的那一份，先在 Overglyph 里确认效果好、没有变慢。
2. 新仓库发新版本，打包插件。
3. Overglyph 改版本号，跑完测试再合并。可以自动开这个 PR。

两边的版本可以不同，所以 `.warmtex` 里的锁和记录要兼容：看不懂的记录就当作没有，完整编译一次。

**名字**（定了）：2027-01-02 从 `quicktex` 改成 `warmtex`，因为有一个同名的 Vim 插件，用户也是同一群人。仓库是 `xiaoxl/warmtex`，现在只有说明和许可证，代码等发布插件之前再搬过去。分两个仓库：`warmtex` 放 `warmtex`、`warmtex-quarto`、`foliosync`、`foliosync-web`、`runner`、`warmtex-cli` 和 VS Code 插件，`overglyph` 放编辑器。

## 8. 步骤

每一步做完 Overglyph 都照常能用，随时可以停在那里。**前三步都在现在的仓库里做**，接口稳定以后再搬，免得两个仓库来回改。

1. **调度层**（做完了）：把“什么时候编译”从界面搬进 `warmtex`，Overglyph 改用它。
   通过的标准：现有的窗口测试全部通过；打字不变卡，编译不变慢。
2. **清理**（做完了）：启动程序的部分分成 `crates/runner`，`warmtex` 只依赖它；每份文档自己指定 TeX 的位置；中间文件集中到一个文件夹；输出可以放旁边；加锁。
3. **独立程序和 VS Code 插件**（`editors/vscode`，第一版做完了）。自动构建会打出 Windows 的插件包；`npm test` 在真的 VS Code 里和 LaTeX Workshop 一起测。
4. **搬到新仓库**，带上提交历史和测试，自动构建；写英文说明，发 0.1。

以后可选：替代 `latexmk` 的命令（别的编辑器改一行配置，保存后加速）；LSP；给 Quarto 的建议。

## 9. PDF 模块 foliosync 和 Quarto

`warmtex` 管从源文件到 PDF，`foliosync` 管 PDF 打开以后的事。**`foliosync` 的核心是 PDF 预览和源文件的同步与高亮**；画页面、选字和搜索是为了凑成完整的预览，画页面靠 hayro。两个互不依赖，Overglyph 都直接编译进去。

| `crates/foliosync` | 内容 |
|---|---|
| `Document`、`text` | 用 hayro 画页面（在自己的线程里），文字、链接、目录、搜索，深色页面 |
| `synctex` | LaTeX 的对应：源文件第几行在哪里，页面上某处是哪一行，正在写的地方在哪里 |
| `quarto` | 把中间 `.tex` 的行换算回 `.qmd`，包括 `{{< include >}}` 进来的文件 |
| `Drag` | 用鼠标选中时框的是哪一块 |

**边界**：从“已经有了一份 PDF”开始，到“告诉你画面、文字和位置”为止。一个功能两边都用得上、又不需要知道界面长什么样，才放进来。

- 不归它：怎么生成 PDF（`warmtex` 和 `crates/warmtex-quarto`）；滚动、缩放、按键、颜色和窗口（各自的界面）；Quarto 的网页预览，只有 `{{< include >}}` 的行号对应是两种预览共用的。
- 还没定：页面怎么排、放大时只画看得见的那一块，现在在 Overglyph 的 `preview.rs` 里。做 VS Code 的窗口时如果也用得上，再搬进来。

搬的时候比过（Linux，58 页的手册，交替各 5 次，全部画完的中位数）：之前 602 毫秒，之后 492 毫秒，差别是机器抖动，没有变慢；SyncTeX 也没有变慢。

### VS Code 里的 PDF 窗口

把 `foliosync` 编译成 WebAssembly，在 VS Code 的窗口里画。设置有两种：自动（装了 LaTeX Workshop 就用它的，没装用我们的）、总用我们的。Quarto 的 PDF 它不管，用我们的。

小样比过（Linux，没有显卡，Chromium，页面宽 1600 像素，毫秒）：

| | hayro 网页版 | pdf.js | hayro 直接编译 |
|---|---|---|---|
| 37 页文字，重新打开并画第一页 / 画一页 | 7 / 6 | 17 / 17 | 5 / 3 |
| 1500 个半透明点，画一页 | 14 | 41 | 13 |
| 曲线 / 渐变，画一页 | 8 / 10 | 20 / 24 | 6 / 2 |
| 每页一张不同的 JPEG，1600×900 / 4000×3000，画一页 | 26 / 109 | 35 / 116 | 12 / 60 |
| 每页一张不同的 8 位 PNG，1600×900，画一页 | 27 | 48 | 24 |
| 6 页同一张 16 位 PNG（8 MB，很少见），画一页 | 111 | 23 | 94 |

只有最后一种 pdf.js 快。它的做法：JPEG 交给浏览器解码；同一张图在第二页又出现时才留着解码后的结果（最多约 50 MB）；缩小时交给画布，每次减半。hayro 只留字形，不留照片，每画一次都重新解码，按目标大小用更好的方法缩小。正常的照片解码一次就够快，**现在不改 hayro**；真论文里碰到慢的页面再说。Overglyph 已经留着画好的整页，往回滚不用重画。

网页里不能开线程，所以画页面的部分分成了不用线程的 `Painter`，Overglyph 的 `Document` 也用它。

做成的样子：`crates/foliosync-web` 是 WebAssembly 接口；`editors/vscode/web/` 是网页，`worker.ts` 在后台线程里画页面、查位置，每个版本的 PDF 一个，下一个提前备好；`src/pdf.ts` 在插件里读文件、对应编辑器。选中、跳转、打字后更新、缩放、翻页、搜索、目录和深色页面都做了。Ctrl+F 由插件声明，不在网页里处理：VS Code 会把网页收到的按键再交给代码编辑器，两边会同时打开查找。

### 和 Quarto 插件配合

和对 LaTeX Workshop 一样：它有的用它的，不改它。看过它的源码（1.143.0）：

- 它有正式的接口 `getQuartoPath()`，说它用的是哪个 Quarto。我们用同一个。
- 预览是在 VS Code 的终端里运行 `quarto preview`，PDF 显示在它的网页窗口里，没有和源文件的对应。
- VS Code 允许插件给所有终端设环境变量（`environmentVariableCollection`）。

所以把 Overglyph 里给 Quarto 加速的办法（`PATH` 最前面放同名的替身，见 WARMTEX.md）搬了过来，**不由我们启动 Quarto**：

1. 插件把替身的文件夹放进终端的 `PATH`（`editors/vscode/src/quarto.ts`）。只在用到 Quarto 时才放：装了它的插件，或者项目里有 `.qmd`。替身就是 `warmtex` 程序，换了引擎的名字。
2. Quarto 插件照常在终端里预览。排 PDF 时叫到替身，替身通过管道问插件，插件再交给 `warmtex serve`。插件本来就开着，所以平时不多留任何等着的程序，真有 PDF 要排才启动。
3. 排好以后，在 `.quarto/overglyph/文件名/` 里留一份 PDF、SyncTeX 和 `.lines.json`（中间 `.tex` 的每一行来自哪个文件的哪一行）。我们的 PDF 窗口读这三个，跳转和高亮就落在 `.qmd` 和它引入的文件上。正在渲染哪个文件，Quarto 放在环境变量 `QUARTO_DOCUMENT_FILE` 里。

- **不是 Quarto 启动的引擎不接手**：用户自己在终端里运行 `pdflatex`、`latexmk` 和以前一样。排版有错、有不认识的参数、插件不在，也都交给真的引擎，所以 Quarto 的错误说明和自动装宏包照旧。
- 排版用的是 `crates/warmtex-quarto` 里的 `Typesetter`，和 Overglyph 同一份。
- **`warmtex-quarto` 管所有和 Quarto 有关的事**：PDF 加速、边写边更新、网页预览、代码运行，不再细分。它在 `warmtex` 上面，把 `.qmd` 变成 `.tex` 再交下去；只依赖 `warmtex`、`foliosync`、`runner`，不依赖 Overglyph。用户选定的程序在哪里，由 Overglyph 启动时用 `tools::look_in` 告诉它；没人告诉就按 `PATH` 找。
- 已经开着的终端不受影响，要新开一个。管道的名字记在工作区里，重开 VS Code 后不变。
- Quarto 自己装的 TinyTeX 它会直接用，不看 `PATH`，这时不能加速，也没有跳转。

实测（Linux，一页多的小文档，pdfLaTeX，从请求渲染到看见新页面）：1.9 秒变成 0.5 秒，其中排版 0.1 秒，其余是 Quarto 自己的。其中约 0.6 秒省在 `tlmgr --version`：Quarto 1 每做一个 PDF 都要问三次它能不能运行，所以它也有替身，只对 Quarto 的这个问题直接回答，其他都交给真的 `tlmgr`。

| 谁来做 | 什么 |
|---|---|
| Quarto 插件 | 语法、补全、运行代码、网页预览、启动渲染 |
| `warmtex` | 渲染 PDF 时加速，边写边更新 |
| `foliosync` | Quarto 的 PDF 窗口，和 `.qmd` 互相跳转、高亮 |

### `.qmd` 的边写边更新

Quarto 渲染过一次以后，打字停下来就更新我们窗口里的 PDF，不存盘。用的还是 Overglyph 的办法（`Typesetter::live`）：让 Quarto 把编辑器里的文字转成 `.tex`，排版由待命的引擎做。磁盘上的 `.qmd` 和 Quarto 做好的 PDF 都不动。

- **格式**：替身看不出 Quarto 在做哪种 PDF（`pdf`、`acm-pdf`……），所以拿存盘的版本转换一次，和 Quarto 真正写出来的 `.tex` 逐字比较，一样才用。都不一样就不做边写边更新。
- **不和 Quarto 抢**：两边都会在文档旁边写同名的 `.tex`。所以一存盘就停下我们的转换，等 Quarto 排完再继续，最多等 5 秒；如果存盘后 Quarto 没有来，以后就不再等。有没存盘的修改时，自己在终端里渲染同一份文档，仍有很小的可能撞上。
- **限制**：只用 Quarto 1（插件用的就是它），所以有代码的文档要渲染才更新；改了设置也一样。引入的文件按磁盘上的内容算。
- 实测（Linux，三页的小文档）：从打字到看见新页面 1.5 秒，其中排版 0.1 秒，其余几乎都是 Quarto 转换，它每次都要重新启动。第一次要先做上面的比较，要几秒。Windows（GitHub 的机器，真正的 VS Code）：保存到看见新 PDF 约 1 秒，边写边更新约 2.2 秒，第一次 4.6 秒。一拿到 `.tex` 就结束 Quarto：它以为排版失败，还会去查原因，在 Windows 上要好几秒。结束时，如果 `.tex` 在那以后又被写过，那是用户自己的 Quarto 写的，不动它。
- 幻灯片也快：Quarto 和 Pandoc 的 beamer 带 `ignorenonframetext`，两页之间的内容会被逐个跳过，我们让待命引擎停下来的代码也会。所以让 beamer 的跳过循环认得我们的一个命令，碰到就先停，读后面的正文之前再接着跳。手写的 beamer 没有这个选项，本来就快。

### 已知没加速的


## 10. 风险

| 风险 | 应对 |
|---|---|
| 搬调度层时把 Overglyph 弄坏 | 单独一步，只搬不改行为，靠现有的测试和 Windows 实测把关 |
| 别人的文档比我们试过的杂得多 | 拿不准就退回 `latexmk`；`doctor` 说明原因；先标成试用 |
| 内存：每份文档等着的引擎占 100 到 400 MB | 最多同时留两份文档的引擎，超过就结束最久没用的；可以设 |
| 和 LaTeX Workshop 同时开 | 文档里写清楚怎么分工；发现它也在编译时提醒 |
| macOS 没有试过 | 第 4 步以前在自动构建里跑全部测试 |
| 多一个项目要维护 | Overglyph 本来就靠它，没有两套代码 |

## 11. 要你决定的

1. 名字。
2. 什么时候公开，建议第 4 步做完、自己用过一阵以后。

## 参考

- [LaTeX Workshop：自定义编译命令](https://github.com/James-Yu/LaTeX-Workshop/wiki/Compile)
- [Vim 插件 QuickTex](https://github.com/DerWeh/quicktex)
