# 把 LaTeX 加速拆成独立模块：方案

状态：方案，还没有开始做。加速本身怎么做见 [QUICKTEX.md](QUICKTEX.md)，这里只说怎么拆、别的编辑器怎么接。

## 1. 目标

- 别的编辑器**不改代码，只写几行配置**就能用上加速；想要边写边更新的，也只需要实现很少几个接口。
- 仍然用本机的 TeX，不改 LaTeX，拿不准就退回 `latexmk`，结果和正常编译一样。
- Overglyph 自己也用同一份，不留两套。

不做：PDF 阅读器、补全和语法检查（`texlab` 已经有）、编辑器界面、自带 TeX。

## 2. 现在缺什么

`crates/quicktex` 已经不依赖界面，难的部分（引擎待命、编号提前算、退回 `latexmk`、没存盘的也排）都在里面。还差四样：

| 缺的 | 现在在哪里 | 怎么办 |
|---|---|---|
| **什么时候编译**：停下多久才排、编译中又改了怎么办、机器忙时休息多久、没有旧结果时先编译一次 | 写在 Overglyph 的界面里（`workspace/build.rs`、`wait.rs`） | 搬出来，做成“调度”层。**工作量主要在这里** |
| **引擎活过一次命令**：命令行程序一退出，等着的引擎也没了 | 只有常驻的程序能用上加速 | 加一个后台服务 |
| **找 TeX、启动程序、调优先级** | `crates/host`，其中混着 Overglyph 自己的东西（状态文件、升级、q2） | 只带走 `process` 和 `urgency`；TeX 的位置改成由调用的人给，不给就用 `PATH` |
| **输出放在 `.tex` 旁边** | 我们默认放 `out/`，多数编辑器放在旁边 | 见第 6 节 |

## 3. 整体结构

```
  命令行 / 替代 latexmk      LSP 服务（标准输入输出）      Rust 程序（Overglyph、Quarto）
            \                        |                          /
             ------------  调度：收改动，决定何时编译  ------------
                                     |
                     核心：Session（现在的 crates/quicktex）
                                     |
                        本机的 TeX、latexmk、Biber ……
```

三个入口用同一个调度层，行为一致；Overglyph 也改用它。

## 4. 别的编辑器怎么接：三档

### A. 当成编译命令（只改配置）

```
quicktex build -lualatex -synctex=1 -outdir=out main.tex
```

- 参数、返回值、日志的位置照着 `latexmk`，凡是能自定义编译命令的编辑器都能用：VS Code 的 LaTeX Workshop、VimTeX、TeXstudio、Emacs、Sublime Text。
- 第一次运行时启动一个后台服务，引擎留在里面；以后每次 `build` 只是把活交给它，等它做完，再把日志照 `latexmk` 的样子印出来。
- **得到**：保存后很快出 PDF。**得不到**：边写边更新，因为编辑器没有把没存盘的内容交给我们。
- 不认识的参数、服务连不上：直接运行真的 `latexmk`，不报错，也不比原来差。

### B. 当成语言服务器（推荐给边写边更新用）

```
quicktex lsp
```

原来的设计是自己定一套 JSON。**建议改用 LSP**，因为它正好已经有我们要的东西：

| 我们需要 | LSP 里现成的 |
|---|---|
| 没存盘的内容 | `didOpen`、`didChange`、`didSave`，编辑器自己会发 |
| 显示错误和警告 | `publishDiagnostics`，编辑器自己会标出来 |
| 正在编译的提示 | 进度通知 |
| “现在编译”“停下” | `executeCommand` |

所以支持 LSP 的编辑器（Neovim、Helix、Emacs、Sublime Text、Kate）多半**只写配置就有边写边更新**，不用写插件。VS Code 和 Zed 要有一个很薄的扩展来启动它。可以和 `texlab` 同时开：补全归它，编译归我们，要把它自己的“保存后编译”关掉。

LSP 里没有的，加几个自己的消息，不认得的编辑器可以不理：

| 消息 | 内容 |
|---|---|
| `quicktex/result` | PDF 的位置、是不是最后一份、有没有错误、用了多久、为什么用了 `latexmk` |
| `quicktex/held` | 写到一半没有排：哪一行、什么没有封口 |
| `quicktex/cursor`（编辑器发来） | 光标的位置，引擎可以停得更靠近；不发也行，照最近改的地方算 |
| `quicktex/picture`（编辑器发来） | 单独画光标处的 TikZ 图 |

`textDocument/build` 这个名字沿用 `texlab` 的，已经会发它的编辑器可以直接用。

**PDF 怎么刷新**：PDF 换掉以后，SumatraPDF、Skim、zathura、Okular 这类阅读器，以及 LaTeX Workshop 的预览，会自己重新读。跳转用 SyncTeX 文件，里面写的是用户自己的文件名，现有的做法照常能用。

### C. 当成 Rust 库

Overglyph 和 Quarto 的替身用。只碰下面几个接口：

```rust
let mut doc = Document::open(Job { main, engine, out, tex }, Options { .. }, |event| ..);
doc.changed(path, Some(text));   // 编辑器里的内容；None：已经和硬盘上一样
doc.saved();                     // 用户保存了，要尽快
doc.cursor(path, line);          // 可以不调用
doc.build(Full);                 // 用户要求完整编译
doc.cancel();
```

`event` 只有几种：开始、在等什么、有结果、写到一半、停下了、不能加速（为什么）。**这就是“指定的接口”**，A 和 B 都是它外面的一层壳。

## 5. 后台服务

只有 A 档需要。B 档由编辑器启动，编辑器关了它就结束。

- 一个用户一个，第一次 `build` 时启动；十分钟没有活就自己退出，内存都还回来。时间可以设；`--no-server` 完全不用它，也就没有加速。
- 只在本机连接，带随机口令（Quarto 的替身已经是这样做的）；口令放在只有用户自己能读的文件夹。
- 升级以后版本对不上，旧的退出，新的接手。
- `quicktex status` 看有哪些引擎在等、占多少内存，`quicktex stop` 全部结束。

## 6. 要先解决的问题

1. **输出放在 `.tex` 旁边**。实测可以加速（一小段的文档，0.53 秒变成 0.07 秒），但是：
   - 会在用户的文件夹里留下 `standby/` 和 `overglyph-main.last`。改成集中放在一个隐藏文件夹 `.quicktex/` 里，引擎用的副本和记录都在里面。
   - `out` 写成空的时，每次都退回 `latexmk`，写成 `.` 才行。要统一成一种写法。
   - 引擎的副本必须在输出文件夹下面才找得到，所以不能全部挪到系统的缓存里。
2. **两个程序同时编译一份文档**（例如 Overglyph 和 VS Code 都开着）：输出文件夹里放一把锁，后来的不加速，只等前一个做完。
3. **安全**。LaTeX 和 `latexmkrc` 都能运行程序。规则和各编辑器现在的 `latexmk` 一样，不多给权限：`-shell-escape` 只在用户写明时才有；没存盘的内容里有会运行程序的，不排，等保存。LSP 打开文件时**什么都不编译**，用户保存或要求编译过一次以后才边写边更新。
4. **全局的状态**：现在工具的位置、是否在打字、运行记录是整个程序一份。服务里同时有几份文档，要改成每份文档各有一份。
5. **提示的文字**：核心只给代号和英文，翻译由编辑器管。

## 7. 放在哪里

新仓库，Apache-2.0，里面：

| crate | 内容 |
|---|---|
| `quicktex`（库） | 现在的核心，加上调度层和启动程序的部分 |
| `quicktex-cli`（程序） | `build`、`watch`、`lsp`、`status`、`stop`、`doctor`（检查 TeX 找到没有、为什么没有加速） |
| `editors/` | 各编辑器的配置示例；VS Code 的薄扩展 |

发布：Windows、macOS、Linux 各一个程序文件，没有别的依赖。Overglyph 引用它的某个固定版本。

**名字要换**：`quicktex` 在 crates.io 和 npm 上没有人用，但有一个同名的 Vim 插件（展开 LaTeX 缩写的），正好是同一群用户，会混淆。拆之前定下来就行。

## 8. 步骤

每一步做完 Overglyph 都照常能用，随时可以停在那里。**前四步都在现在的仓库里做**，接口稳定以后再搬，免得两个仓库来回改。

1. **调度层**：把“什么时候编译”从界面搬进 `quicktex`，做成第 4 节 C 的 `Document`，Overglyph 改用它。
   通过的标准：现有的窗口测试一条不改，全部通过；打字不变卡，编译不变慢。
2. **清理**：`host` 分开、每份文档各有状态、中间文件集中到一个文件夹、输出放旁边、锁。
3. **LSP**（B 档），先用 Neovim 和 VS Code 试，Windows 上也试。
4. **命令行和后台服务**（A 档），用 LaTeX Workshop、VimTeX、TeXstudio 试。
5. **搬到新仓库**，带上提交历史和测试，三个系统自动构建；写英文说明，发 0.1。
6. 之后：给 Quarto 的建议（一个通用的“用这个程序编译 `.tex`”的开关）就有了现成的程序可以指。

先做 LSP 再做命令行，是因为它不需要后台服务，更简单，而且边写边更新是别的工具没有的，最能说明价值。

## 9. 风险

| 风险 | 应对 |
|---|---|
| 搬调度层时把 Overglyph 弄坏 | 单独一步，只搬不改行为，靠现有的测试和 Windows 实测把关 |
| 别人的文档比我们试过的杂得多 | 拿不准就退回 `latexmk`；`doctor` 说明原因；先标成试用 |
| 内存：每份文档等着的引擎占 100 到 400 MB | 最多同时留两份文档的引擎，超过就结束最久没用的；可以设 |
| 编辑器之间的差别 | 只承诺试过的几个，其余写“应该可以” |
| macOS 没有试过 | 第 5 步以前在自动构建里跑全部测试 |
| 多一个项目要维护 | Overglyph 本来就靠它，没有两套代码 |

## 10. 要你决定的

1. 名字。
2. 第一批保证能用的编辑器，建议 VS Code 和 Neovim。
3. 什么时候公开，建议第 5 步做完、自己用过一阵以后。

## 参考

- [`texlab` 自己加的消息](https://docs.rs/crate/texlab/4.2.1/source/docs/custom_messages.md)
- [LaTeX Workshop：自定义编译命令](https://github.com/James-Yu/LaTeX-Workshop/wiki/Compile)
- [VimTeX：通用的编译命令](https://sources.debian.org/src/vim-vimtex/2.17-4/autoload/vimtex/compiler/generic.vim)
- [Vim 插件 QuickTex](https://github.com/DerWeh/quicktex)
