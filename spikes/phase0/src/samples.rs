//! Generated test documents, so the user doesn't have to prepare any.

const HANZI: &str = "本文研究了在噪声条件下非参数回归估计量的收敛速度并给出了相应的置信区间构造方法";

fn hanzi(n: usize, seed: usize) -> String {
    HANZI.chars().cycle().skip(seed % 37).take(n).collect()
}

/// LaTeX with at least `lines` lines and at least `bytes` bytes.
pub fn latex(lines: usize, bytes: usize) -> String {
    let mut s = String::from("\\documentclass{ctexart}\n\\usepackage{amsmath}\n\\begin{document}\n");
    let mut n = 3;
    let mut i = 0;
    while n < lines || s.len() < bytes {
        i += 1;
        s.push_str(&format!(
            "\\section{{第 {i} 节 {}}}\\label{{sec:{i}}}\n\
             % 注释：这一段由程序生成\n\
             {}，见公式~\\eqref{{eq:{i}}} 和文献 \\cite{{ref{i}}}。令 $x_{{{i}}} \\in \\mathbb{{R}}^n$。\n\
             \\begin{{equation}}\\label{{eq:{i}}}\n\
             \x20 \\hat\\theta = \\operatorname*{{arg\\,max}}_\\theta \\sum_{{i=1}}^n \\log p(x_i \\mid \\theta)\n\
             \\end{{equation}}\n\
             \\begin{{itemize}}\n  \\item \\textbf{{{}}}\n  \\item The estimator converges at rate $n^{{-1/2}}$.\n\\end{{itemize}}\n\n",
            hanzi(6, i),
            hanzi(60, i),
            hanzi(8, i),
        ));
        n += 11;
    }
    s.push_str("\\end{document}\n");
    s
}

/// One line in the middle has `n` Chinese characters.
pub fn long_line(n: usize) -> String {
    format!("第一行\n{}\n最后一行\n", hanzi(n, 0))
}

/// Markdown with `n` inline formulas and `n` display formulas.
pub fn markdown(n: usize) -> String {
    let mut s = String::from(MARKDOWN_HEAD);
    for i in 1..=n {
        s.push_str(&format!(
            "\n## 第 {i} 节\n\n{}，其中 $\\hat\\theta_{{{i}}} = \\frac{{a_{{{i}}}}}{{b}}$ 是估计量。\n\n\
             $$\n\\int_0^{{{i}}} \\sqrt{{1 + x^{{{i}}}}}\\,dx = \\sum_{{k=1}}^{{\\infty}} \\frac{{(-1)^k}}{{k^{{{i}}}}}\n$$\n",
            hanzi(50, i),
        ));
    }
    s
}

const MARKDOWN_HEAD: &str = r"# 公式和中文的对齐检查

行内公式要和文字在同一条基线上：中文 $x$ 中文 $y = \frac{1}{2}$ 中文 $\sum_i a_i$ 中文 $g^{2^n}$，英文 text $f(x)$ text。

**加粗 $E=mc^2$** 里也要正常；**后面直接是汉字 $E=mc^2$**时会显示源码，这是已知问题。

公式里的中文不能是空白：$\text{速度} = \frac{\text{路程}}{t}$

$$
\begin{aligned}
\hat\theta &= \operatorname*{arg\,max}_{\theta} \sum_{i=1}^{n} \log p(x_i \mid \theta) \\
\left\lVert x \right\rVert_2 &= \sqrt{\int_{-\infty}^{\infty} \frac{\text{路程}}{1+x^2}\,dx}
\end{aligned}
$$

$$
f(x) = \begin{cases} x^2 & x \ge 0 \\ -x & \text{其他情况} \end{cases}
\qquad
\begin{pmatrix} 1 & 0 & \cdots \\ 0 & 1 & \ddots \end{pmatrix}
\qquad
X_n \xrightarrow{d} \mathcal{N}(0, 1)
$$

写错的公式要显示源码和原因：$\frac{1}{$ 和 $\nosuchcommand x$
";
