[English](README.md) | [简体中文](README.zh-CN.md)

# PDFTrans Pro 2.0

Your agent translates the paper. A **native Rust executable** places the translation on the original pages and checks the result. It works locally without a Python runtime. Use the same skill in Codex, Claude Code, opencode and DSH.

- Read compact batches and revise a phrase without resending the paragraph.
- Keep formulas, figures and table values in place. The engine tracks source glyphs, relocates clickable citations and flags ambiguous targets.
- Review paired crops and warnings for changed numbers, retained prose and text that had to shrink. Failed builds leave the previous output in place.

[Download a native package](https://github.com/palelunar/pdftrans-pro/releases/tag/v2.0.0) · [Python edition](https://github.com/palelunar/pdftrans-skill) · [Changes](CHANGELOG.md)

## Install or upgrade

Prebuilt packages are available for Windows x64, Linux x64 and macOS on Apple silicon or Intel. The installer checks the archive against a pinned SHA-256 digest. It needs PowerShell on Windows, or Bash, curl and tar on Unix.

~~~powershell
irm https://raw.githubusercontent.com/palelunar/pdftrans-pro/main/install.ps1 | iex
~~~

~~~bash
curl -fsSL https://raw.githubusercontent.com/palelunar/pdftrans-pro/main/install.sh | bash
~~~

The default installs into detected clients. From a checkout, run `./install.ps1 -Tool codex` or `./install.sh codex` to target one client. Other choices are `claude`, `opencode` and `dsh`. DSH uses `$DSH_HOME/skills` or `~/.dsh/skills`. A legacy checkout can use `-Tool dsh -HarnessPath PATH` or `./install.sh dsh PATH`.

The installer backs up changed files in `~/.pdftrans/backups/pdftrans-pro/` and leaves unrelated files alone. Restart the session after updating. For manual installation, extract the release and copy the entire `pdftrans-pro/` folder into your client's skills directory.

## Translate

Ask the agent to translate a PDF into your target language, preserve the layout and save a separate file. For a manual run, work from the installed skill directory and use absolute document paths.

On Windows use `.\pdftrans-pro.exe` for the commands below.

~~~sh
./pdftrans-pro paper.pdf --plan
./pdftrans-pro paper.pdf --batch --brief
./pdftrans-pro paper.pdf --apply batch1.json
# Repeat batch and apply until src is empty.
./pdftrans-pro paper.pdf translated.pdf
./pdftrans-pro verify paper.pdf translated.pdf --complete
~~~

Return the current batch token with a JSON object such as `{"batch":"<token>","dst":{"1":"Translated title"},"keep":[2]}`. Re-read the batch after each change. See the [workflow reference](pdftrans-pro/references/format.md). Use a PDF with selectable text and fonts covering your target language. Set `PDFTRANS_SIMSUN` and `PDFTRANS_SIMHEI` to override body and heading font files. Scans need OCR first. Check meaning and layout separately, even if verification passes.

## Upgrading existing projects

Keep your original PDF and plan. Finish a Python Pro job with [PDFTrans Standard](https://github.com/palelunar/pdftrans-skill), or import exact matches into a new file with `./pdftrans-pro paper.pdf --import old.jsonl --plan-file rust.jsonl`. Keep using the same `--plan-file rust.jsonl` for that job. Review conflicts after partial imports. Rust uses direct replacement. Python's overlay mode stays in Standard. Password-protected inputs produce **unencrypted** plans, previews and output.

For source builds run `cargo build --release --locked --manifest-path engine/Cargo.toml` before the local installer. The prebuilt downloads include the executable. A source checkout alone does not.

[Previous version](https://github.com/palelunar/pdftrans-pro/tree/pre-v2) · [License](LICENSE)
