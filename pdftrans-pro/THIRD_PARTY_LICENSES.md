# PDFTrans Pro 2.0第三方依赖与许可清单

> 生成自 `Cargo.lock`（`cargo metadata --locked --offline`）。共计 **123** 个第三方 crate。按包名筛查，未命中 `*-sys`、`cc`、`cmake`、`bindgen` 或 MuPDF。此项不替代发布前的运行库及许可复核。

## 许可分布汇总

| SPDX 许可表达式 | Crate 数量 |
|---|---:|
| `MIT OR Apache-2.0` | 57 |
| `Apache-2.0 OR MIT` | 25 |
| `MIT` | 9 |
| `MIT/Apache-2.0` | 4 |
| `Unicode-3.0` | 4 |
| `(MIT OR Apache-2.0) AND Unicode-3.0` | 3 |
| `BSD-3-Clause OR Apache-2.0` | 3 |
| `Zlib OR Apache-2.0 OR MIT` | 3 |
| `BSD-3-Clause` | 2 |
| `MIT OR Apache-2.0 OR Zlib` | 2 |
| `MIT OR Zlib OR Apache-2.0` | 2 |
| `Zlib` | 2 |
| `(Apache-2.0 OR MIT) AND BSD-3-Clause` | 1 |
| `0BSD OR MIT OR Apache-2.0` | 1 |
| `Apache-2.0` | 1 |
| `BSD-3-Clause AND MIT` | 1 |
| `BSD-3-Clause/MIT` | 1 |
| `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | 1 |
| `Unlicense OR MIT` | 1 |

## 完整传递依赖明细

| Crate | 版本 | 许可 | 仓库 |
|---|---|---|---|
| `ab_glyph_rasterizer` | `0.1.10` | `Apache-2.0` | https://github.com/alexheretic/ab-glyph |
| `adler2` | `2.0.1` | `0BSD OR MIT OR Apache-2.0` | https://github.com/oyvindln/adler2 |
| `aes` | `0.9.4` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/block-ciphers |
| `alloc-no-stdlib` | `2.0.4` | `BSD-3-Clause` | https://github.com/dropbox/rust-alloc-no-stdlib |
| `alloc-stdlib` | `0.2.4` | `BSD-3-Clause` | https://github.com/dropbox/rust-alloc-no-stdlib |
| `anyhow` | `1.0.102` | `MIT OR Apache-2.0` | https://github.com/dtolnay/anyhow |
| `arrayvec` | `0.7.9` | `MIT OR Apache-2.0` | https://github.com/bluss/arrayvec |
| `autocfg` | `1.5.2` | `Apache-2.0 OR MIT` | https://github.com/cuviper/autocfg |
| `bitflags` | `2.13.2` | `MIT OR Apache-2.0` | https://github.com/bitflags/bitflags |
| `block-buffer` | `0.12.3` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/utils |
| `block-padding` | `0.4.2` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/utils |
| `brotli` | `8.0.4` | `BSD-3-Clause AND MIT` | https://github.com/dropbox/rust-brotli |
| `brotli-decompressor` | `5.0.3` | `BSD-3-Clause/MIT` | https://github.com/dropbox/rust-brotli-decompressor |
| `bytemuck` | `1.25.2` | `Zlib OR Apache-2.0 OR MIT` | https://github.com/Lokathor/bytemuck |
| `bytemuck_derive` | `1.12.1` | `Zlib OR Apache-2.0 OR MIT` | https://github.com/Lokathor/bytemuck |
| `cbc` | `0.2.1` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/block-modes |
| `cfg-if` | `1.0.5` | `MIT OR Apache-2.0` | https://github.com/rust-lang/cfg-if |
| `cipher` | `0.5.3` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/traits |
| `color` | `0.3.3` | `Apache-2.0 OR MIT` | https://github.com/linebender/color |
| `const-oid` | `0.10.3` | `Apache-2.0 OR MIT` | https://github.com/RustCrypto/formats |
| `core_detect` | `1.0.0` | `MIT/Apache-2.0` | https://github.com/thomcc/core_detect |
| `cpubits` | `0.1.1` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/utils |
| `cpufeatures` | `0.3.2` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/utils |
| `crc32fast` | `1.5.6` | `MIT OR Apache-2.0` | https://github.com/srijs/rust-crc32fast |
| `crypto-common` | `0.2.2` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/traits |
| `digest` | `0.11.3` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/traits |
| `ecb` | `0.2.1` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/block-modes |
| `encoding_rs` | `0.8.44` | `(Apache-2.0 OR MIT) AND BSD-3-Clause` | https://github.com/hsivonen/encoding_rs |
| `equivalent` | `1.0.3` | `Apache-2.0 OR MIT` | https://github.com/indexmap-rs/equivalent |
| `euclid` | `0.22.14` | `MIT OR Apache-2.0` | https://github.com/servo/euclid |
| `fastrand` | `2.5.0` | `Apache-2.0 OR MIT` | https://github.com/smol-rs/fastrand |
| `fdeflate` | `0.3.7` | `MIT OR Apache-2.0` | https://github.com/image-rs/fdeflate |
| `fearless_simd` | `1.4.0` | `Apache-2.0 OR MIT` | https://github.com/linebender/fearless_simd |
| `fearless_simd_macros` | `0.1.0` | `Apache-2.0 OR MIT` | https://github.com/linebender/fearless_simd |
| `flate2` | `1.1.11` | `MIT OR Apache-2.0` | https://github.com/rust-lang/flate2-rs |
| `foldhash` | `0.2.0` | `Zlib` | https://github.com/orlp/foldhash |
| `font-types` | `0.12.7` | `MIT OR Apache-2.0` | https://github.com/googlefonts/fontations |
| `getrandom` | `0.4.4` | `MIT OR Apache-2.0` | https://github.com/rust-random/getrandom |
| `glifo` | `0.5.0` | `Apache-2.0 OR MIT` | https://github.com/linebender/vello |
| `guillotiere` | `0.7.0` | `MIT/Apache-2.0` | https://github.com/nical/guillotiere |
| `hashbrown` | `0.17.2` | `MIT OR Apache-2.0` | https://github.com/rust-lang/hashbrown |
| `hayro` | `0.10.0` | `Apache-2.0 OR MIT` | https://github.com/LaurenzV/hayro |
| `hayro-ccitt` | `0.6.0` | `Apache-2.0 OR MIT` | https://github.com/LaurenzV/hayro |
| `hayro-cmap` | `0.1.2` | `Apache-2.0 OR MIT` | https://github.com/LaurenzV/hayro |
| `hayro-font` | `0.6.0` | `Apache-2.0 OR MIT` | https://github.com/LaurenzV/hayro |
| `hayro-interpret` | `0.10.0` | `Apache-2.0 OR MIT` | https://github.com/LaurenzV/hayro |
| `hayro-jbig2` | `0.5.0` | `Apache-2.0 OR MIT` | https://github.com/LaurenzV/hayro |
| `hayro-jpeg2000` | `0.6.0` | `Apache-2.0 OR MIT` | https://github.com/LaurenzV/hayro |
| `hayro-postscript` | `0.2.0` | `Apache-2.0 OR MIT` | https://github.com/LaurenzV/hayro |
| `hayro-syntax` | `0.10.0` | `Apache-2.0 OR MIT` | https://github.com/LaurenzV/hayro |
| `hybrid-array` | `0.4.16` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/hybrid-array |
| `indexmap` | `2.15.0` | `Apache-2.0 OR MIT` | https://github.com/indexmap-rs/indexmap |
| `inout` | `0.2.6` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/utils |
| `itoa` | `1.0.19` | `MIT OR Apache-2.0` | https://github.com/dtolnay/itoa |
| `kurbo` | `0.13.2` | `Apache-2.0 OR MIT` | https://github.com/linebender/kurbo |
| `libc` | `0.2.192` | `MIT OR Apache-2.0` | https://github.com/rust-lang/libc |
| `linebender_resource_handle` | `0.1.1` | `Apache-2.0 OR MIT` | https://github.com/linebender/raw_resource_handle |
| `log` | `0.4.35` | `MIT OR Apache-2.0` | https://github.com/rust-lang/log |
| `lopdf` | `0.48.0` | `MIT` | https://github.com/J-F-Liu/lopdf.git |
| `md-5` | `0.11.0` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/hashes |
| `memchr` | `2.8.4` | `Unlicense OR MIT` | https://github.com/BurntSushi/memchr |
| `miniz_oxide` | `0.8.9` | `MIT OR Zlib OR Apache-2.0` | https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide |
| `miniz_oxide` | `0.9.1` | `MIT OR Zlib OR Apache-2.0` | https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide |
| `moxcms` | `0.8.2` | `BSD-3-Clause OR Apache-2.0` | https://github.com/awxkee/moxcms.git |
| `multiversion_no_op` | `1.0.0` | `Apache-2.0 OR MIT` | https://github.com/hsivonen/multiversion_no_op |
| `nom` | `8.0.0` | `MIT` | https://github.com/rust-bakery/nom |
| `num-traits` | `0.2.19` | `MIT OR Apache-2.0` | https://github.com/rust-num/num-traits |
| `once_cell` | `1.21.4` | `MIT OR Apache-2.0` | https://github.com/matklad/once_cell |
| `peniko` | `0.6.1` | `Apache-2.0 OR MIT` | https://github.com/linebender/peniko |
| `phf` | `0.13.1` | `MIT` | https://github.com/rust-phf/rust-phf |
| `phf_generator` | `0.13.1` | `MIT` | https://github.com/rust-phf/rust-phf |
| `phf_macros` | `0.13.1` | `MIT` | https://github.com/rust-phf/rust-phf |
| `phf_shared` | `0.13.1` | `MIT` | https://github.com/rust-phf/rust-phf |
| `pic-scale` | `0.7.18` | `BSD-3-Clause OR Apache-2.0` | https://github.com/awxkee/pic-scale |
| `png` | `0.18.1` | `MIT OR Apache-2.0` | https://github.com/image-rs/image-png |
| `polycool` | `0.4.0` | `MIT OR Apache-2.0` | https://github.com/linebender/kurbo |
| `proc-macro2` | `1.0.109` | `MIT OR Apache-2.0` | https://github.com/dtolnay/proc-macro2 |
| `pxfm` | `0.2.4` | `BSD-3-Clause OR Apache-2.0` | https://github.com/awxkee/pxfm |
| `quote` | `1.0.47` | `MIT OR Apache-2.0` | https://github.com/dtolnay/quote |
| `r-efi` | `7.2.0` | `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | https://github.com/r-efi/r-efi |
| `rangemap` | `1.10.0` | `MIT/Apache-2.0` | https://github.com/jeffparsons/rangemap |
| `read-fonts` | `0.46.0` | `MIT OR Apache-2.0` | https://github.com/googlefonts/fontations |
| `read-fonts` | `0.47.0` | `MIT OR Apache-2.0` | https://github.com/googlefonts/fontations |
| `rustc-hash` | `2.1.5` | `Apache-2.0 OR MIT` | https://github.com/rust-lang/rustc-hash |
| `rustversion` | `1.0.23` | `MIT OR Apache-2.0` | https://github.com/dtolnay/rustversion |
| `scopeguard` | `1.2.0` | `MIT OR Apache-2.0` | https://github.com/bluss/scopeguard |
| `serde` | `1.0.228` | `MIT OR Apache-2.0` | https://github.com/serde-rs/serde |
| `serde_core` | `1.0.228` | `MIT OR Apache-2.0` | https://github.com/serde-rs/serde |
| `serde_derive` | `1.0.228` | `MIT OR Apache-2.0` | https://github.com/serde-rs/serde |
| `serde_json` | `1.0.157` | `MIT OR Apache-2.0` | https://github.com/serde-rs/json |
| `sha2` | `0.11.3` | `MIT OR Apache-2.0` | https://github.com/RustCrypto/hashes |
| `simd-adler32` | `0.3.10` | `MIT` | https://github.com/mcountryman/simd-adler32 |
| `simdutf8` | `0.1.5` | `MIT OR Apache-2.0` | https://github.com/rusticstuff/simdutf8 |
| `siphasher` | `1.0.6` | `MIT OR Apache-2.0` | https://github.com/jedisct1/rust-siphash |
| `skrifa` | `0.49.0` | `MIT OR Apache-2.0` | https://github.com/googlefonts/fontations |
| `skrifa` | `0.50.0` | `MIT OR Apache-2.0` | https://github.com/googlefonts/fontations |
| `smallvec` | `1.16.7` | `MIT OR Apache-2.0` | https://github.com/smallvec/smallvec |
| `stable_deref_trait` | `1.2.1` | `MIT OR Apache-2.0` | https://github.com/storyyeller/stable_deref_trait |
| `stringprep` | `0.1.5` | `MIT/Apache-2.0` | https://github.com/sfackler/rust-stringprep |
| `subsetter` | `0.2.6` | `MIT OR Apache-2.0` | https://github.com/typst/subsetter |
| `syn` | `2.0.119` | `MIT OR Apache-2.0` | https://github.com/dtolnay/syn |
| `syn` | `3.0.10` | `MIT OR Apache-2.0` | https://github.com/dtolnay/syn |
| `synstructure` | `0.14.0` | `MIT` | https://github.com/mystor/synstructure |
| `thiserror` | `2.0.24` | `MIT OR Apache-2.0` | https://github.com/dtolnay/thiserror |
| `thiserror-impl` | `2.0.24` | `MIT OR Apache-2.0` | https://github.com/dtolnay/thiserror |
| `tinyvec` | `1.13.3` | `Zlib OR Apache-2.0 OR MIT` | https://github.com/Lokathor/tinyvec |
| `ttf-parser` | `0.25.1` | `MIT OR Apache-2.0` | https://github.com/harfbuzz/ttf-parser |
| `typenum` | `1.20.1` | `MIT OR Apache-2.0` | https://github.com/paholg/typenum |
| `unicode-bidi` | `0.3.18` | `MIT OR Apache-2.0` | https://github.com/servo/unicode-bidi |
| `unicode-ident` | `1.0.27` | `(MIT OR Apache-2.0) AND Unicode-3.0` | https://github.com/dtolnay/unicode-ident |
| `unicode-normalization` | `0.1.26` | `(MIT OR Apache-2.0) AND Unicode-3.0` | https://github.com/unicode-rs/unicode-normalization |
| `unicode-properties` | `0.1.5` | `(MIT OR Apache-2.0) AND Unicode-3.0` | https://github.com/unicode-rs/unicode-properties |
| `vello_common` | `0.4.0` | `Apache-2.0 OR MIT` | https://github.com/linebender/vello |
| `vello_cpu` | `0.4.0` | `Apache-2.0 OR MIT` | https://github.com/linebender/vello |
| `weezl` | `0.2.1` | `MIT OR Apache-2.0` | https://github.com/image-rs/weezl |
| `yoke` | `0.8.4` | `Unicode-3.0` | https://github.com/unicode-org/icu4x |
| `yoke-derive` | `0.8.4` | `Unicode-3.0` | https://github.com/unicode-org/icu4x |
| `zerofrom` | `0.1.8` | `Unicode-3.0` | https://github.com/unicode-org/icu4x |
| `zerofrom-derive` | `0.1.8` | `Unicode-3.0` | https://github.com/unicode-org/icu4x |
| `zlib-rs` | `0.6.10` | `Zlib` | https://github.com/trifectatechfoundation/zlib-rs |
| `zmij` | `1.0.23` | `MIT` | https://github.com/dtolnay/zmij |
| `zune-core` | `0.5.6` | `MIT OR Apache-2.0 OR Zlib` | https://github.com/etemesi254/zune-image |
| `zune-jpeg` | `0.5.19` | `MIT OR Apache-2.0 OR Zlib` | https://github.com/etemesi254/zune-image/tree/dev/crates/zune-jpeg |
