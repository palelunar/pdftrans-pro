[English](README.md) | 简体中文

# PDFTrans Pro

PDFTrans Pro 让模型按段翻译论文，再把译文放回原页。读者可以对着原图读译文，也可以只翻表格里的文字、保留旁边的数值。

## Pro 强在哪？

- **少拼碎句。** 在 25 页的 RCaware-nnUNetv2 论文上，旧版 PDFTrans 把原文拆成 7,336 个计划条目，其中 7,077 个只有一两个词。Pro 按原文块生成 448 条，条目少了 94%，模型可以连着上下文翻译正文。
- **找下一段时少读内容。** 模型可以先扫待填条目的短预览，再展开需要翻译的原文。19 页的 ESRVS 论文完整计划有 73,779 个字符，待填概览只有 7,219 个字符。这衡量的是挑选段落时要读多少文字，整篇翻译的 token 消耗另计。
- **只改需要翻译的区域。** 在 ESRVS 第 18 页的超参数表里，Pro 将 48 个文字片段整理成 12 个候选单元格。只翻译 6 个标签后，把原文和译本按 144 dpi 渲染对照，右侧数值列逐像素一致。正文中的复杂行内公式仍需看预览复核。

**相同译文，生成的 PDF 更小。** Pro 保存时只嵌入用到的字形。下表用同一份原文和已填译文，对比[上一版 Pro](https://github.com/palelunar/pdftrans-pro/commit/e470ec358aad06dd1f0ccf348a7a5570f19c33cd) 与[改进版](https://github.com/palelunar/pdftrans-pro/commit/b706fcb7295f58ac13c8254616ace4fef49868ed)。耗时为同机单次生成 PDF 的时间。

| 论文 | 两版写入的译文条数 | 输出 PDF（上版 → 改进版） | 生成耗时（上版 → 改进版） |
|---|---:|---:|---:|
| SA-UNetv2（5 页） | 44 | 15.75 → 0.86 MB | 1.81 → 0.87 秒 |
| ESRVS（19 页） | 93 | 17.32 → 2.50 MB | 2.04 → 1.07 秒 |

## 安装

本地新版：

```powershell
.\install.ps1 -Tool codex
.\install.ps1 -Tool dsh
```

macOS/Linux 可运行 `./install.sh codex` 或 `./install.sh dsh`。两套安装脚本均支持 `codex`、`claude`、`opencode` 和 `dsh`。省略参数时自动检测已安装的工具。

DSH 默认安装到 `~/.dsh/skills/pdftrans-pro/`。设置了 `DSH_HOME` 时使用该目录下的 `skills/`。仍可用 `-Tool dsh -HarnessPath <仓库路径>` 或 `./install.sh dsh <仓库路径>` 安装到指定仓库的 `.agents/skills/`。

已发布版本的一行安装命令（仓库本地修改需发布后才会包含）：

```powershell
irm https://raw.githubusercontent.com/palelunar/pdftrans-pro/main/install.ps1 | iex
```

```bash
curl -fsSL https://raw.githubusercontent.com/palelunar/pdftrans-pro/main/install.sh | bash
```

所有平台共用 [pdftrans-pro/](pdftrans-pro/) 一份技能。手动安装时复制整个目录，保留 `scripts/` 和 `references/`。

## 使用

需要 Python 和 PyMuPDF：`pip install pymupdf`。从技能目录运行：

```bash
python scripts/pdftrans.py paper.pdf --plan
python scripts/pdftrans.py paper.pdf --batch
python scripts/pdftrans.py paper.pdf --apply -
# 模型通过标准输入回填 JSON，重复以上两步直到 src 为空
python scripts/pdftrans.py paper.pdf paper_translated.pdf
python scripts/verify.py paper.pdf paper_translated.pdf --complete
```

- 模型只需返回批次凭据、编号和译文，例如 `{"batch":"本批凭据","dst":{"31":"模型"},"keep":[32]}`。未提交的编号留在待填列表。计划变更后重新取批次。
- 跨页续句可连读分写。表格或公式可用 [parts](pdftrans-pro/references/format.md) 仅替换指定文字，保留周围的符号与数字。链接能唯一定位时恢复，无法匹配的目标记入报告。
- 仍可直接编辑 `paper.pdf.pdftrans/plan.jsonl`。空白条目保留原文并视为待处理，`status: "skip"` 表示有意保留。`fallback` 表示未能安全替换，交付时说明原因。
- 只读取一个计划，不自动合并文件、不执行旧 Python 译文。
- 正文按块处理；表格可用 SPAN 保留基线、RECT 定位单元格。格式见技能内 `references/format.md`。
- 不再提取字体整页重绘。无法排入的条目保留原文并提示；原 PDF 不覆盖。
- 只产生计划、输出 PDF 和一份 `.report.json`，不生成任务清单、进度镜像或成批问题截图。
- 默认局部替换文字。若它损坏公式，可用 `--overlay` 白底覆盖；底层原文仍存在，彩色背景需特别目检。
- Windows 默认宋体/黑体；用 `PDFTRANS_SIMSUN`、`PDFTRANS_SIMHEI` 指定其他字体。扫描件需先 OCR。
- 验证覆盖页数、页面尺寸、图片对象、链接、译文和保留文本。默认允许部分计划，`--complete` 额外检查范围覆盖和报告版本。模型负责结合语境与局部图像复查异常，结构检查无法证明语义正确。

旧任务先将实际生效的译文合成单个 JSONL，再用 `--plan-file` 指定；旧文件不会被清理。本地评测材料不上传到此仓库。

## 少读、少返工

- `--list --pending --pages 1-3`：紧凑的本批待填视图；用 `--show 页 块` 按需取全文。
- `--merge 页 块范围`：合并同页碎片；`--cells 页 块`：为文字表格生成候选单元格。修改保留一份计划备份。
- `--preview 1,3-5` 渲染页面。原文和译本路径同时传入时，`--preview --entries 31` 可生成原译局部对照。用 `--batch --entries 31` 调出已有译文修订。
- 自动中文断行、标点避头尾和字体子集化；缩字号超过10%会提示。无需额外依赖。
- 图注可用 `style: "caption"`，其他对齐用 `align`。同栏相邻的正文译段按原文的段间距接排，图表等版式锚点保持原位。

## 维护

直接在 `pdftrans-pro/` 修改技能。在仓库根目录运行 `python -B -m unittest discover -s tests -v` 检查翻译流程和安装路径。

[许可证](LICENSE)
