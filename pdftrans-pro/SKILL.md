---
name: pdftrans-pro
license: See LICENSE
description: "翻译 PDF 或制作保留版式的论文译本，尽量保留图片、公式和表格；不用于仅总结或提取文字。"
---

# PDFTrans Pro

把 PDF 译成指定语言并另存，保留图表、公式和引用。使用装有 PyMuPDF 的 Python，Windows 默认宋体/黑体，其他环境设置 `PDFTRANS_SIMSUN`、`PDFTRANS_SIMHEI`。

```bash
python scripts/pdftrans.py paper.pdf --plan
python scripts/pdftrans.py paper.pdf --batch
python scripts/pdftrans.py paper.pdf --apply -
python scripts/pdftrans.py paper.pdf out.pdf
python scripts/verify.py paper.pdf out.pdf --complete
```

按批读取 `src`，把本批 `batch` 原样带回。用 UTF-8 标准输入提交一个 JSON，或用文件名代替 `-`。重复取文、提交，直到范围内 `src` 为空。局部任务给取文和验证加同一 `--pages 1-3`。

```json
{"batch":"本批凭据","dst":{"31":"模型","32":"参数量"},"keep":[33]}
```

- 续句连读、分框写回。沿用已有术语，核对数字、引用和限定条件。作者、参考文献条目、纯数字及独立公式通常用 `keep`，表格说明和分组标签要译。
- 读构建与验证摘要。遇到公式、挤压或内容疑点，按编号用 `paper.pdf out.pdf --preview --entries 31` 看原译局部，`paper.pdf --batch --entries 31` 取回修订。用 [片段工具](references/format.md) 可只译公式周围文字。
- 自行修复并重建复查。同一问题最多换两种办法，仍无法安全替换就用 `fallback` 写明原因并继续。交付译本时标明残留问题。脚本无法判断语义。
