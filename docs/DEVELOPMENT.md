# 开发说明

## 1. 三个仓库

| 仓库 | 放什么 |
|---|---|
| `overglyph`（这里） | 编辑器 |
| [`warmtex`](https://github.com/xiaoxl/warmtex) | 没有界面的部分：LaTeX 加速、Quarto、PDF 和源文件的同步 |
| [`warmtex-vscode`](https://github.com/xiaoxl/warmtex-vscode) | VS Code 插件 |

Overglyph 在 `Cargo.toml` 的 `[workspace.dependencies]` 里写死 `warmtex` 的某个提交，编译时由 Cargo 下载并编译进程序，中间没有别的进程，也没有多一层开销。**`warmtex` 有了新提交，这里不会自己变**，见第 7 节。

改动放在哪一边：

- 知道窗口、标签、按键、颜色或语言的 → 这里。
- 从源文件到 PDF、Quarto、PDF 上的位置和画面，而且不需要知道界面的 → `warmtex`。
- 拿不准时先放这里，第二个编辑器也要用时再搬。

**Overglyph 自己的速度和效果排第一**。为了别的编辑器改 `warmtex` 时，也要在这里确认没有变慢。

## 2. 装什么

- [Rust](https://rustup.rs)，版本由 `rust-toolchain.toml` 定，`rustup` 会自己装。
- Windows：Visual Studio 的 C++ 生成工具。
- Linux：`sudo apt install libwebkit2gtk-4.1-dev`。
- 可选：TeX Live、Quarto 1、q2、R、Python、Git。没有装时，要用到它们的测试会直接跳过。

```
cargo run --release -p overglyph            # 运行编辑器
cargo run --release -p overglyph -- demo    # 打开示例文件夹
cargo run -p overglyph-cli -- tools         # 命令行：找到了哪些工具
```

开发版（不带 `--release`）的界面明显慢，量速度要用发布版。

## 3. 代码在哪里

依赖只有一个方向：`app` 用其他的，其他的不用 `app`。**只有 `app` 依赖 GPUI。**

| crate | 从哪里读起 |
|---|---|
| `app` | 见下表 |
| `core` | `file.rs` 读写和编码，`project.rs` 项目和参考文件夹，`settings.rs` 设置，`config.rs` 项目自己的设置（`.overglyph.toml`），`render.rs` Markdown 预览用的文字处理，`recovery.rs` 意外退出后的恢复 |
| `tex` | 很薄：把项目设置变成 `warmtex` 要的主文件和引擎 |
| `math` | 收集宏、编号、交给 RaTeX 排版 |
| `terminal` | `session.rs` 运行，`screen.rs` 屏幕内容，`program.rs` 能开的程序，`tools.rs` 检查工具。项目的 Python 和 R 环境、往控制台输入什么在 `warmtex` 仓库的 `consoles` |
| `git` | 运行 Git、解析状态、比较两个版本 |
| `host` | 程序目录、原子写文件、状态、日志、找 TeX、升级 |
| `i18n` | `lang/zh.toml` 和 `lang/en.toml`，少一条就编译不过 |
| `theme` | 颜色，测试保证每种底色上的字都看得清 |
| `cli` | `overglyph-cli` |

`app` 里：

| 文件 | 管什么 |
|---|---|
| `main.rs`、`lib.rs` | 启动；把用户选定的工具位置告诉 `warmtex-quarto` |
| `workspace.rs` | 一个窗口：菜单、侧栏、标签、状态栏，打开、保存和关闭 |
| `workspace/build.rs` | 编译和渲染。用 `warmtex::queue::Queue` 决定什么时候做，在后台线程里用 `Session` |
| `workspace/wait.rs` | 慢的时候在等什么 |
| `workspace/follow.rs` | 预览跟着当前文件 |
| `workspace/live.rs` | Quarto 的网页预览 |
| `workspace/sketch.rs` | 单独预览一张图 |
| `workspace/out.rs` | 拆出去的窗口 |
| `workspace/options.rs`、`tools.rs`、`environment.rs` | 设置页、检查工具、选环境 |
| `workspace/git.rs`、`git.rs` | 运行 Git；Git 面板和比较 |
| `dock.rs` | 标签和拆分。只有这个文件直接用 `dockspace` |
| `editor.rs`、`fault.rs`、`syntax.rs`、`complete.rs` | 一个标签里的文字、错误标记、高亮、补全 |
| `preview.rs` | PDF 面板，画面和位置来自 `foliosync` |
| `markdown.rs`、`math.rs`、`photos.rs` | Markdown 预览、公式、图片 |
| `web.rs` | 网页面板。注入网页的脚本在 `foliosync` |
| `console.rs`、`plots.rs` | 终端、画的图。光标处该运行哪一段在 `warmtex-editing` |
| `actions.rs`、`palette.rs` | 所有命令、快捷键和菜单；命令面板 |

常见的几件事：

- **加一个命令**：在 `actions.rs` 里登记（名字、快捷键、放在哪个菜单），两种语言各加一条文字，在 `workspace.rs` 或它的子文件里处理。命令面板会自动有它。
- **加一个设置**：`core/src/settings.rs` 里加字段和默认值，`options.rs` 里加到设置页，写明说明文字。在后台一直等着的东西，都要有自己的设置。
- **加一条界面文字**：`zh.toml` 和 `en.toml` 各加一条，占位符要一致。

## 4. 规矩

- **打字不能卡**：主线程不读写文件，不等进程。后台的结果带着版本号，文档已经改了就丢掉。设 `OVERGLYPH_PACE=文件` 可以量每次按键到下一帧的时间。
- **不信任的文件夹里什么都不运行**。启动程序时直接传参数，不经过 shell。
- 不丢用户的内容：先写临时文件再改名；磁盘上的文件被别的程序改过时先问。
- 注释、提交说明、程序内部的消息用英文，开发文档用中文。`README.md` 和 `README.zh-CN.md` 一起改。
- 公开的东西要有文档注释；不用 `unsafe`；每行最多 120 个字符。
- 许可证：能用 MIT、Apache-2.0 这类的代码；GPL 的只能当作独立的程序启动。复制来的代码写进 `NOTICE`。

## 5. 测试

```
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --exclude phase0
```

| 位置 | 测什么 |
|---|---|
| 各 `src/*.rs` 里的 `tests` | 一个文件自己的逻辑 |
| `crates/app/tests/window.rs` | **最重要的**：在模拟的窗口里打开、编辑、保存、编译、拆分、恢复 |
| `crates/app/tests/environments.rs` | 项目的 Python 和 R 环境 |
| `crates/tex/tests/`、`crates/git/tests/`、`crates/terminal/tests/` | 用真的 TeX、Git、R 和 Python |

- 窗口的测试里时钟是模拟的，但读写文件在真的后台线程里。用现成的 `settle`、`wait_for_build` 这类函数等结果，不要写死等多久。
- `app` 里 `#[cfg(test)] mod tests` 不要写 `use super::*`：会把 `gpui` 的 `test` 宏带进来，盖掉标准的。
- 在 Linux 上也可以先检查 Windows 的代码能不能编译：`cargo check --workspace --target x86_64-pc-windows-gnu`。
- 测试用的文档都自己编，或者用 `demo/`。**不要放真实的论文**，仓库和构建日志都是公开的。

## 6. 自动构建和发版

| 文件 | 什么时候 | 做什么 |
|---|---|---|
| `.github/workflows/windows.yml` | 推到 `main` 或 `claude/…`，只改文档的除外 | `exe`：编译、真的打开一次并截图、收集许可证、打包；`test`：全部测试（没有 TeX） |
| `.github/workflows/try.yml` | 改了它自己或 `Cargo.toml` | 装上 TinyTeX 和 Quarto，在真的 Windows 上测编译和窗口。`.github/try/*.ps1` 是以前用过的、真的点鼠标和按键的脚本，要用时在这里调用 |

`.github/licenses.py` 把程序里所有第三方的许可证收集成一个文件，`warmtex` 也在里面。

发版：

1. 改 `Cargo.toml` 里的 `version`，运行 `cargo update -w`。
2. 写 `docs/releases/版本号.md`，英文在前，中文在后。
3. 合并到 `main`，提交说明里带上 `[release]`。编译和测试都通过后，自动建一个草稿。
4. 看一眼截图，试一下 zip，再由人在 GitHub 上点发布。程序里的“检查更新”从发布页取最新的一版。

## 7. 升级和修改 warmtex

**升级**：把 `Cargo.toml` 里几处 `rev` 都换成新的提交（要一样，不然会编译进两份），然后

```
cargo update -p warmtex -p warmtex-quarto -p foliosync -p runner
cargo test --workspace --exclude phase0
```

通过了再提交。因为改了 `Cargo.toml`，`try.yml` 也会在 Windows 上用真的 TeX 测一遍。

**两边一起改**：把 `warmtex` 克隆到旁边，在这里的 `Cargo.toml` 末尾临时加上

```toml
[patch."https://github.com/xiaoxl/warmtex"]
warmtex = { path = "../warmtex/crates/warmtex" }
warmtex-editing = { path = "../warmtex/crates/warmtex-editing" }
warmtex-quarto = { path = "../warmtex/crates/warmtex-quarto" }
consoles = { path = "../warmtex/crates/consoles" }
foliosync = { path = "../warmtex/crates/foliosync" }
runner = { path = "../warmtex/crates/runner" }
```

改好、在这里确认效果和速度以后：先提交并推送 `warmtex`，等它的测试通过；再去掉这几行，把 `rev` 换成刚推的提交。**不要把 `[patch]` 提交上来**，别人那里没有这个文件夹。

**会影响速度的改动**，要和原来的比：同一份文档，交替各量几次，比中位数。怎么量见 [warmtex 的说明](https://github.com/xiaoxl/warmtex/blob/main/docs/developing.md)。

## 8. 用户报告问题时

- “编译慢”“不更新”：请用户用**编译 → 复制编译报告**，里面有每次用了多久、为什么没有加速。
- “找不到某个程序”：**文件 → 检查工具**，或者 `overglyph-cli tools`。
- 原因在 `warmtex` 里的，在那边修好并加测试，再升级这里。

## 9. 拆分前后的性能

0.1.16（拆分以前）和 `3c1c545`（三个仓库，补全和大纲也用 `warmtex` 的）轮流在同一台 Linux 机器上跑，条件和 README 的“性能”一节相同。**没有变慢，差别都在波动以内。**

| | 0.1.16 | 拆分以后 |
|---|---|---|
| 启动到第一帧 | 210–291 毫秒 | 205–236 毫秒 |
| 按键到下一帧，中位 / 95% | 19 / 36 毫秒 | 20 / 37 毫秒 |
| 保存到新 PDF 显示（8 次） | 0.71–0.97 秒 | 0.67–1.00 秒 |
| 打字到新 PDF 显示（各 52 次，中位 / 平均） | 1.03 / 1.09 秒 | 1.04 / 1.08 秒 |
| 第一次编译 | 4.2–4.4 秒 | 4.1–4.5 秒 |
| 内存：只编辑 / 打开 PDF | 267 / 318 MB | 268 / 318–321 MB |
| 补全 `\ref`，大纲（286 KB，2000 个文件） | 6.6、0.7 毫秒 | 6.5、0.7 毫秒 |
| 程序大小 | 87.2 MB | 87.2 MB |

打字的数据用 `OVERGLYPH_PACE` 量，见 `crates/app/src/pace.rs`。比较两个版本时，两份源码不要共用一个 `target`：它们的包名和版本一样，`cargo` 可能不重新编译，比来比去是同一个程序。先用 `sha256sum` 确认。
