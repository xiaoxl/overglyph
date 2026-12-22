# Triscript

用 Rust 写的 LaTeX、Markdown 和 Quarto 编辑器。目前可以：

- 编辑：多标签、拆分、崩溃恢复，项目和参考文件夹，整个文件夹的搜索，文件树里新建、改名和删除
- LaTeX：编译、问题列表、PDF 和正文互相定位；命令、环境、引用、文献和文件名的补全
- PDF：搜索、复制文字、点击链接
- Markdown 和 Quarto：带公式的即时预览；Quarto 渲染成网页或 PDF

设计和没做完的部分见 [设计文档](docs/DESIGN.md)。

## Windows 版

每次推送后由 GitHub Actions 生成：打开仓库的 Actions 页，点最近一次成功的 Windows 运行，在底部的 Artifacts 里下载 `Triscript-windows-x64`。程序没有签名，第一次运行时 Windows 可能会警告。

## 从源码运行

```
cargo run --release -p triscript -- 文件或文件夹
```

需要 Rust；Windows 上还需要 Visual Studio 的 C++ 生成工具，Linux 上需要 `libwebkit2gtk-4.1-dev`。编译 LaTeX 需要 TeX Live，或者 MiKTeX 加上 Perl。渲染 Quarto 需要 q2 或 Quarto 1，都装了时先用 q2。
