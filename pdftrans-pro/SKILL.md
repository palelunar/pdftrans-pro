---
name: pdftrans-pro
license: See LICENSE
description: 用 Rust 版 PDFTrans Pro 翻译有文本层的 PDF 论文并另存，保留原版式、图表、公式与可点击引文。
---

# PDFTrans Pro

程序和 SKILL.md 在同一目录。Windows 用 .\pdftrans-pro.exe，Linux 和 macOS 用 ./pdftrans-pro。缺程序时安装对应平台的 [完整包](https://github.com/palelunar/pdftrans-pro/releases/tag/v2.0.0)。按用户指定语言翻译，使用 UTF-8，另存译本。旧 Python 计划请先看 [迁移说明](references/format.md)，勿覆盖。PowerShell 示例

```powershell
$tool = '.\pdftrans-pro.exe'
& $tool paper.pdf --plan
& $tool paper.pdf --batch --brief
& $tool paper.pdf --apply batch1.json
& $tool paper.pdf out.pdf
& $tool verify paper.pdf out.pdf --complete
```

每批读 `src`，原样带回 `batch`（包括可能的 `~`）。提交一个 JSON 后重新取批，直到 `src` 为空。可用 `--apply -` 读标准输入。只处理本批编号，`before/after` 仅供理解。无需读取整份计划。

```json
{"batch":"本批凭据","dst":{"1":"标题","3":"方法"},"keep":"2,4-7","fallback":{"8":"无法安全定位的正文"}}
```

- `--brief` 默认每批约 6000 字符，所选范围超过 20 页时约 8500 字符（单批 JSON 控制在约 9.2 KB 以内，避免终端输出截断）。可用 `--limit 6000` 减小批次。末尾文献区可能给出 `keep_suggestion`，核对只有参考条目和页码后再把范围填入 `keep`，附录和后续正文要继续翻译。
- 连读跨栏、跨页和断词，按原框分写。保留机构上标编号、型号、数值、正负号、网址和方括号引文。图表引用写作“图 1”“表 2”。保留作者、年份及 a/b 后缀、脚注号和链接标签（如 GitHub），重复标签按原顺序逐个保留。目录保留原行数、节号和页码。翻译机构、正文、图表题、表头、分组和参考文献标题。重点检查 `hints.header` 和 `unit_header`，标签简短，单位紧跟译文。
- 作者、邮箱、数值行、指标缩写、独立公式、图内标签和参考文献条目可 `keep`。提示仅供参考。节选项要翻译时先用 `--batch --entries 12` 取全文。保护项 `protected/rotated`（含 ActualText 或不支持的绘制状态）不可改写，若有应译正文则 `fallback` 说明。
- 按 `review` 和缩字提示用 `--batch --entries 12,15-16` 局部核对。长译文只改一处可提交 `{"batch":"新凭据","replace":{"12":["唯一旧短语","新短语"]}}`，匹配不唯一就扩展上下文。用 `paper.pdf out.pdf --preview --entries 12` 看原译局部。放不下先精简或调整相邻续句，再重建复查。链接报错先按编号核对引用，别整批改成保留。同一问题最多尝试两种修法，仍不安全则回退并报告。
- `CHECKED` 只表示技术检查通过。报告回退、疑点和无文字层页码，图片内文字未做 OCR。处理有密码的输入前说明，输出、计划和预览不保留密码保护。
