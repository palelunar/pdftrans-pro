[English](README.md) | [简体中文](README.zh-CN.md)

# PDFTrans Pro 2.0

让智能体翻译论文，**Rust 引擎**负责将译文写回原页、处理排版并检查成品。预编译版无需 Python，Codex、Claude Code、opencode 和 DSH 共用一份技能。

- 按批读取原文，局部修改长段落时只提交需要替换的短语。
- 追踪原文字形，尽量保留公式、图表和数值，重新定位引文、脚注与链接。无法确认目标时提示修订。
- 可对照原译局部预览，核对数字变化、疑似漏译和字号缩小。构建失败时保留上一份成品。

[下载对应平台安装包](https://github.com/palelunar/pdftrans-pro/releases/tag/v2.0.0) · [Python 标准版](https://github.com/palelunar/pdftrans-skill) · [更新记录](CHANGELOG.md)

## 安装与升级

提供 Windows x64、Linux x64、macOS Apple 芯片和 Intel 版。安装脚本按平台选包并核对预置的 SHA-256。Windows 使用 PowerShell，其他系统需要 Bash、curl 和 tar。

~~~powershell
irm https://raw.githubusercontent.com/palelunar/pdftrans-pro/main/install.ps1 | iex
~~~

~~~bash
curl -fsSL https://raw.githubusercontent.com/palelunar/pdftrans-pro/main/install.sh | bash
~~~

默认安装到检测到的客户端。在仓库目录执行 `./install.ps1 -Tool codex` 或 `./install.sh codex` 可单独安装，也可选择 `claude`、`opencode`、`dsh`。DSH 默认使用 `~/.dsh/skills`，可通过 `DSH_HOME` 指定根目录。旧版检出目录可用 `-Tool dsh -HarnessPath 路径` 或 `./install.sh dsh 路径`。

更新前把有变化的同名文件备份到 `~/.pdftrans/backups/pdftrans-pro/`，保留用户其他文件。安装后重启会话。手动安装可从发行包解压，把整个 `pdftrans-pro/` 放进客户端的技能目录。

## 使用

可以直接告诉智能体“把这篇论文翻译成简体中文，保留原版式和引用，另存 PDF 并验证”。手动操作时在安装后的技能目录中运行，文档使用绝对路径。

Windows 将以下命令中的程序名换成 `.\pdftrans-pro.exe`。

~~~sh
./pdftrans-pro paper.pdf --plan
./pdftrans-pro paper.pdf --batch --brief
./pdftrans-pro paper.pdf --apply batch1.json
# 重复取批和提交，直到 src 为空。
./pdftrans-pro paper.pdf translated.pdf
./pdftrans-pro verify paper.pdf translated.pdf --complete
~~~

每次提交原样带回批次凭据，例如 `{"batch":"本批凭据","dst":{"1":"译文标题"},"keep":[2]}`。修改后重新取批。详见[工作流说明](pdftrans-pro/references/format.md)。需要可选中文字的 PDF 和覆盖目标语言的字体。用 `PDFTRANS_SIMSUN`、`PDFTRANS_SIMHEI` 指定正文和标题字体。扫描件需先 OCR。技术验证通过后仍要核对语义和版面。

## 旧任务迁移

保留原 PDF 和原计划。旧 Python Pro 计划可交给[标准版](https://github.com/palelunar/pdftrans-skill)继续，也可用 `./pdftrans-pro paper.pdf --import old.jsonl --plan-file rust.jsonl` 将能精确匹配的译文导入新文件。后续命令统一追加 `--plan-file rust.jsonl`。部分导入需核对冲突。Rust 使用直接替换，覆盖模式保留在标准版。受密码保护的 PDF 生成的计划、预览和译本均**没有加密**。

从源码编译可在仓库根目录执行 `cargo build --release --locked --manifest-path engine/Cargo.toml`，再运行本地安装脚本。直接使用请下载含程序的发行包。

Pro 采用非商业许可。商业使用需另行获得书面授权并支付约定费用，具体以英文许可证为准。

[升级前版本](https://github.com/palelunar/pdftrans-pro/tree/pre-v2) · [许可证](LICENSE)
