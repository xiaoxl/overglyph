# latexmd

用 Rust 写的 LaTeX、Markdown 和 Quarto 编辑器。已经可以打开、编辑和保存文件，编译和预览还没有做，见 [设计文档](docs/DESIGN.md)。

```
cargo run --release -p latexmd -- 文件或文件夹
```

需要 Rust；Windows 上还需要 Visual Studio 的 C++ 生成工具。
