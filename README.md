# Overglyph

用 Rust 写的 LaTeX、Markdown 和 Quarto 编辑器。目前可以：

- 编辑：自动保存，多标签、拆分、崩溃恢复，项目和参考文件夹，整个文件夹的搜索，文件树里新建、改名和删除
- LaTeX：保存后自动编译、问题列表、PDF 和正文互相定位；命令、环境、引用、文献和文件名的补全
- PDF：搜索、复制文字、点击链接
- Markdown 和 Quarto：带公式的即时预览；Quarto 保存后自动渲染成网页或 PDF
- 粘贴图片：截图后按 `Ctrl+V`，图片存进项目的 `assets` 并写好语法
- PDF 的目录：点一条跳到那一节
- 设置：`Ctrl+,` 打开设置文件，改字体、字号、明暗、自动保存和默认的 LaTeX 引擎，保存后立即生效
- Git：新建仓库、提交、推送、拉取，看每个文件改了什么，连接 GitHub

设计和没做完的部分见 [设计文档](docs/DESIGN.md)。

## Windows 版

在仓库的 Releases 页下载，解压后运行 `Overglyph.exe`，不用安装。每次推送后的最新构建在 Actions 页里，点进一次成功的运行，在底部的 Artifacts 下载。程序没有签名，第一次运行时 Windows 可能会警告。

## 从源码运行

```
cargo run --release -p overglyph -- 文件或文件夹
```

需要 Rust；Windows 上还需要 Visual Studio 的 C++ 生成工具，Linux 上需要 `libwebkit2gtk-4.1-dev`。编译 LaTeX 需要 TeX Live，或者 MiKTeX 加上 Perl。渲染 Quarto 需要 q2 或 Quarto 1，都装了时先用 q2。用 Git 面板需要装 Git；Windows 版的 Git 自带登录 GitHub 的窗口。
