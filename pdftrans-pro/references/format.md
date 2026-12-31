# PDFTrans Pro 2.0

## 从 Python 升级

旧 Python Pro 计划可用 [PDFTrans 标准版](https://github.com/palelunar/pdftrans-skill) 继续完成。Rust 使用不同的字形定位信息。需要转入 Rust 时保留原 PDF 和旧计划，用新的文件名导入。后续命令指定同一份新计划。

~~~sh
./pdftrans-pro paper.pdf --import paper.pdf.pdftrans/plan.jsonl --plan-file rust.jsonl
./pdftrans-pro paper.pdf --batch --brief --plan-file rust.jsonl
./pdftrans-pro paper.pdf --apply batch1.json --plan-file rust.jsonl
./pdftrans-pro paper.pdf out.pdf --plan-file rust.jsonl
./pdftrans-pro verify paper.pdf out.pdf --complete --plan-file rust.jsonl
~~~

只自动迁移能精确对应的条目。若返回部分导入，检查 conflicts，在已创建的新副本上继续补译。不要按两版的数字编号搬运译文。从头开始可改用 --plan --plan-file rust.jsonl。

## 取文和修订

默认计划是 paper.pdf.pdftrans/plan.jsonl。编号从 1 开始，凭据随计划变化。用 --batch --entries 1,5-7 读完整条目，--batch --pages 2-4 --brief 限定范围。局部交付时给 verify 指定相同页码。部分提交后重新取批。

用 --show PAGE BLOCK 查看片段，用 --cells PAGE BLOCK 拆表格或 --merge PAGE A-B 合并同页条目。parts 的每个三元组表示首尾片段号和译文，首尾均包含。未指定的片段保留。拆分后重新取批。

~~~json
{"batch":"本批凭据","parts":{"12":[[0,1,"其中"],[5,7,"为训练样本数。"]]}}
~~~

构建问题见 out.pdf.failed.json，成功报告为 out.pdf.report.json。局部预览会核对原件、计划和译本的版本。使用另一个文件名保留历史成果。完整验证仍需要核对语义、图表和公式。

## 字体与隐私

可用 PDFTRANS_SIMSUN 和 PDFTRANS_SIMHEI 指定本机的正文字体与粗体文件，字体集可用相应的 _INDEX 设置子字体。输入密码可由 PDFTRANS_PASSWORD 提供。译本、计划、报告和预览均为未加密文件。扫描件请先 OCR。
