# Triscript

用 Rust 写的 LaTeX、Markdown 和 Quarto 编辑器。已经可以编辑文件、编译 LaTeX、在旁边看 PDF 并和正文互相定位；Markdown 预览和 Quarto 渲染还没有做，见 [设计文档](docs/DESIGN.md)。

```
cargo run --release -p triscript -- 文件或文件夹
```

需要 Rust；Windows 上还需要 Visual Studio 的 C++ 生成工具。编译 LaTeX 需要 TeX Live，或者 MiKTeX 加上 Perl。
