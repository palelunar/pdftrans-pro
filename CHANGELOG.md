# PDFTrans Pro 2.0.0

PDFTrans Pro moves to a native Rust engine. The agent handles translation. The executable handles glyph-level replacement, font subsetting, compact batches, clickable citations, paired previews and delivery checks without Python.

- Choose Windows x64, Linux x64 (static), macOS arm64 or macOS x86_64. Install a font covering your target language.
- Linux was tested with both GNU and musl builds. The Apple silicon build ran the fixture and plan smoke test. The Intel Mac build was cross-compiled and architecture-checked.
- The installer backs up changed files under `~/.pdftrans/backups/pdftrans-pro/`. Existing Python plans remain readable by [Standard](https://github.com/palelunar/pdftrans-skill). Use --import with a fresh --plan-file to migrate exact matches. The [previous Pro release](https://github.com/palelunar/pdftrans-pro/tree/pre-v2) remains available.
- Protected text may need an explicit fallback. Review translated text and appearance even after technical verification. Outputs from password-protected sources are unencrypted.

## 中文更新说明

Pro 版改用 Rust 原生引擎，预编译包无需 Python。新增紧凑取批、短语修订、字形级写回和引文链接检查。支持 Windows x64、Linux x64、macOS Apple 芯片及 Intel。Intel Mac 包已交叉编译并检查架构，未做 Intel 真机测试。旧 Python Pro 任务可在标准版续译，或通过 --import 导入新计划。沿用 Pro 非商业许可证。
