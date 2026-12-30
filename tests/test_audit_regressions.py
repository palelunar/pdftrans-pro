"""PDFTrans Pro workflow, rendering and packaging regressions."""
import hashlib
import importlib.util
import json
import os
import stat
import struct
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

import pymupdf as pdf
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.t2CharStringPen import T2CharStringPen
from fontTools.pens.ttGlyphPen import TTGlyphPen

LAB = Path(__file__).resolve().parents[1]
DEFAULT_EXE = LAB / "engine/target/release" / ("pdftrans-pro.exe" if os.name == "nt" else "pdftrans-pro")
# Allow the same probes to target the packaged or musl executable without replacing GNU.
EXE = Path(os.getenv("PDFTRANS_TEST_BIN") or DEFAULT_EXE).resolve()


def sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def build_raw_pdf(objects: list[bytes], root_obj: int = 1) -> bytes:
    """用最小标准 PDF 1.4 结构组装完全可控的合成测试 PDF。"""
    out = bytearray(b"%PDF-1.4\n")
    offsets = [0]
    for idx, body in enumerate(objects, 1):
        offsets.append(len(out))
        out.extend(f"{idx} 0 obj\n".encode("ascii"))
        out.extend(body)
        out.extend(b"\nendobj\n")
    xref_pos = len(out)
    out.extend(f"xref\n0 {len(objects) + 1}\n".encode("ascii"))
    out.extend(b"0000000000 65535 f \n")
    for off in offsets[1:]:
        out.extend(f"{off:010d} 00000 n \n".encode("ascii"))
    out.extend(
        f"trailer\n<< /Size {len(objects) + 1} /Root {root_obj} 0 R >>\n"
        f"startxref\n{xref_pos}\n%%EOF\n".encode("ascii")
    )
    return bytes(out)


def make_single_page_pdf(
    stream_bytes: bytes,
    resources_extra: bytes = b"",
    encoding: bytes = b"/WinAnsiEncoding",
) -> bytes:
    res = b"<< /Font << /F1 5 0 R >> " + resources_extra + b">>"
    font_obj = (
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding "
        + encoding
        + b" >>"
    )
    objs = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 260] /Resources "
        + res
        + b" /Contents 4 0 R >>",
        f"<< /Length {len(stream_bytes)} >>\nstream\n".encode("ascii")
        + stream_bytes
        + b"\nendstream",
        font_obj,
    ]
    return build_raw_pdf(objs)


def make_shared_gid_font(path: Path, is_cff: bool) -> None:
    """构造同时把 U+002D ('-') 与 U+2011 ('\u2011') 映射到同一 GID 的 TrueType 或 CFF 字体。"""
    fb = FontBuilder(1000, isTTF=not is_cff)
    order = [".notdef", "A", "B", "C", "hyphen"]
    cmap = {
        ord("A"): "A",
        ord("B"): "B",
        ord("C"): "C",
        ord("-"): "hyphen",
        0x2011: "hyphen",
    }
    fb.setupGlyphOrder(order)
    fb.setupCharacterMap(cmap)
    if is_cff:
        charstrings = {}
        for name in order:
            pen = T2CharStringPen(600, None)
            if name == "hyphen":
                pen.moveTo((100, 260))
                pen.lineTo((500, 260))
                pen.lineTo((500, 340))
                pen.lineTo((100, 340))
                pen.closePath()
            else:
                pen.moveTo((80, 50))
                pen.lineTo((300, 700))
                pen.lineTo((520, 50))
                pen.closePath()
            charstrings[name] = pen.getCharString()
        fb.setupCFF(
            psName="SharedGidCFF-Regular",
            fontInfo={"FullName": "SharedGidCFF Regular", "FamilyName": "SharedGidCFF"},
            charStringsDict=charstrings,
            privateDict={"defaultWidthX": 600, "nominalWidthX": 600},
        )
    else:
        glyf = {}
        for name in order:
            pen = TTGlyphPen(None)
            if name == "hyphen":
                pen.moveTo((100, 260))
                pen.lineTo((500, 260))
                pen.lineTo((500, 340))
                pen.lineTo((100, 340))
                pen.closePath()
            else:
                pen.moveTo((80, 50))
                pen.lineTo((300, 700))
                pen.lineTo((520, 50))
                pen.closePath()
            glyf[name] = pen.glyph()
        fb.setupGlyf(glyf)
    fb.setupHorizontalMetrics({name: (600, 60) for name in order})
    fb.setupHorizontalHeader(ascent=850, descent=-150)
    fam = "SharedGidCFF" if is_cff else "SharedGidTTF"
    fb.setupNameTable(
        dict(familyName=fam, styleName="Regular", fullName=fam + " Regular", psName=fam + "-Regular")
    )
    fb.setupOS2(sTypoAscender=850, sTypoDescender=-150, usWinAscent=850, usWinDescent=150, usWeightClass=400)
    fb.setupPost()
    fb.save(path)


def make_synthetic_elf64(
    e_machine: int = 62,
    interp: bytes | None = None,
    dt_needed: list[bytes] | None = None,
) -> bytes:
    """构造仅含合法 ELF64 头、PT_LOAD、可选 PT_INTERP 与 PT_DYNAMIC/DT_NEEDED 的最小二进制。"""
    ph_count = 1 + (1 if interp is not None else 0) + (1 if dt_needed else 0)
    eh_size = 64
    ph_size = 56
    data_off = eh_size + ph_count * ph_size
    payload = bytearray()
    interp_span = None
    if interp is not None:
        start = data_off + len(payload)
        raw = interp + b"\x00"
        payload.extend(raw)
        interp_span = (start, len(raw))
    dyn_span = None
    if dt_needed:
        while (data_off + len(payload)) % 8:
            payload.append(0)
        strtab_off = data_off + len(payload)
        strtab = bytearray(b"\x00")
        name_offs = []
        for lib in dt_needed:
            name_offs.append(len(strtab))
            strtab.extend(lib + b"\x00")
        payload.extend(strtab)
        while (data_off + len(payload)) % 8:
            payload.append(0)
        dyn_off = data_off + len(payload)
        dyn = bytearray()
        dyn.extend(struct.pack("<qQ", 5, strtab_off))  # DT_STRTAB
        for noff in name_offs:
            dyn.extend(struct.pack("<qQ", 1, noff))  # DT_NEEDED
        dyn.extend(struct.pack("<qQ", 0, 0))  # DT_NULL
        payload.extend(dyn)
        dyn_span = (dyn_off, len(dyn))

    total_len = data_off + len(payload)
    ehdr = struct.pack(
        "<16sHHIQQQIHHHHHH",
        b"\x7fELF\x02\x01\x01" + b"\x00" * 9,
        3,  # ET_DYN
        e_machine,
        1,
        0,
        eh_size,
        0,
        0,
        eh_size,
        ph_size,
        ph_count,
        0,
        0,
        0,
    )
    phdrs = bytearray()
    # PT_LOAD covers entire file at vaddr == file offset
    phdrs.extend(struct.pack("<IIQQQQQQ", 1, 5, 0, 0, 0, total_len, total_len, 0x1000))
    if interp_span is not None:
        off, sz = interp_span
        phdrs.extend(struct.pack("<IIQQQQQQ", 3, 4, off, off, off, sz, sz, 1))
    if dyn_span is not None:
        off, sz = dyn_span
        phdrs.extend(struct.pack("<IIQQQQQQ", 2, 6, off, off, off, sz, sz, 8))
    return ehdr + bytes(phdrs) + bytes(payload)


class AuditRegressions(unittest.TestCase):
    def setUp(self):
        (LAB / "tmp").mkdir(exist_ok=True)
        temp = tempfile.TemporaryDirectory(dir=LAB / "tmp")
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)

    def cmd(self, *args, action=None, ok=True, env=None):
        run_env = dict(os.environ)
        if env:
            run_env.update(env)
        p = subprocess.run(
            [EXE, *map(str, args)],
            cwd=self.base,
            env=run_env,
            timeout=30,
            capture_output=True,
            text=True,
            encoding="utf8",
            input=json.dumps(action, ensure_ascii=False) if action is not None else None,
        )
        self.assertEqual(p.returncode == 0, ok, f"args={args}\nOUT:{p.stdout[:400]}\nERR:{p.stderr[:500]}")
        return p

    def test_p1_01_derived_path_conflicts_preserve_inputs(self):
        src = self.base / "paper.pdf.bak"
        src.write_bytes(make_single_page_pdf(b"BT /F1 12 Tf 40 200 Td (Hello world) Tj ET"))
        orig_sha = sha(src)
        # 显式 --plan-file paper.pdf 使其派生备份 paper.pdf.bak 撞上源 PDF
        self.cmd(src, "--plan", "--plan-file", self.base / "paper.pdf", ok=False)
        self.assertEqual(sha(src), orig_sha)

        # 失败报告 out.pdf.failed.json 撞上显式计划文件时必须拒绝且不破坏计划
        src2 = self.base / "doc.pdf"
        src2.write_bytes(make_single_page_pdf(b"BT /F1 12 Tf 40 200 Td (Short) Tj ET"))
        plan_as_failed = self.base / "out.pdf.failed.json"
        self.cmd(src2, "--plan", "--plan-file", plan_as_failed)
        plan_sha = sha(plan_as_failed)
        self.cmd(src2, self.base / "out.pdf", "--plan-file", plan_as_failed, ok=False)
        self.assertEqual(sha(plan_as_failed), plan_sha)

    def test_p1_01_aliases_and_backup_conflict(self):
        src=self.base/"source.pdf"
        src.write_bytes(make_single_page_pdf(b"BT /F1 12 Tf 40 200 Td (Content text) Tj ET"))
        self.cmd(src,"--plan")
        old=sha(src)
        plan=Path(str(src)+".pdftrans")/"plan.jsonl"
        original=sha(plan)
        b=json.loads(self.cmd(src,"--batch").stdout)
        backup=Path(str(plan)+".bak")
        os.link(src,backup)
        self.cmd(src,"--apply","-",action={"batch":b["batch"],"dst":{"1":"译文"}},ok=False)
        self.assertEqual((sha(src),sha(plan)),(old,original))
        backup.unlink()
        if os.name!="nt":
            backup.symlink_to(src)
            self.cmd(src,"--apply","-",action={"batch":b["batch"],"dst":{"1":"译文"}},ok=False)
            self.assertEqual((sha(src),sha(plan)),(old,original))

    def test_p1_02_atomic_commit_preserves_old_pdf_when_report_is_dir(self):
        src = self.base / "paper.pdf"
        out = self.base / "out.pdf"
        src.write_bytes(make_single_page_pdf(b"BT /F1 12 Tf 40 200 Td (Hello world text) Tj ET"))
        self.cmd(src, "--plan")
        b = json.loads(self.cmd(src, "--batch").stdout)
        self.cmd(src, "--apply", "-", action={"batch": b["batch"], "dst": {"1": "第一版中文译文"}})
        self.cmd(src, out)
        good_sha = sha(out)

        rep = self.base / "out.pdf.report.json"
        rep.unlink()
        rep.mkdir()
        b2 = json.loads(self.cmd(src, "--batch", "--entries", "1").stdout)
        self.cmd(src, "--apply", "-", action={"batch": b2["batch"], "dst": {"1": "第二版中文译文"}})
        self.cmd(src, out, ok=False)
        self.assertEqual(sha(out), good_sha)

    def test_p1_03_actual_text_protected_never_stale_checked(self):
        stream = (
            b"BT /F1 12 Tf 40 200 Td "
            b"/Span << /ActualText (Legacy English) >> BDC (Legacy English) Tj EMC ET"
        )
        src = self.base / "actual.pdf"
        src.write_bytes(make_single_page_pdf(stream))
        self.cmd(src, "--plan")
        b = json.loads(self.cmd(src, "--batch", "--brief").stdout)
        self.assertIn("protected", b.get("hints", {}))
        self.cmd(src, "--apply", "-", action={"batch": b["batch"], "dst": {"1": "新译文"}}, ok=False)
        self.cmd(
            src,
            "--apply",
            "-",
            action={"batch": b["batch"], "fallback": {"1": "含 ActualText 保护"}},
        )

    def test_p1_04_white_on_black_cs_scn_and_red_stroke_preserved(self):
        stream = (
            b"0 0 0 rg 30 165 320 45 re f\n"
            b"BT /DeviceRGB cs 1 1 1 scn /F1 14 Tf 45 182 Td (White headline on black) Tj ET\n"
            b"BT 1 0 0 RG 1.2 w 1 Tr /F1 16 Tf 45 110 Td (Red stroked heading) Tj ET\n"
        )
        src = self.base / "color.pdf"
        out = self.base / "color_out.pdf"
        src.write_bytes(make_single_page_pdf(stream))
        self.cmd(src, "--plan")
        b = json.loads(self.cmd(src, "--batch").stdout)
        self.cmd(
            src,
            "--apply",
            "-",
            action={"batch": b["batch"], "dst": {"1": "黑底白字标题", "2": "红色描边标题"}},
        )
        self.cmd(src, out)
        self.cmd("verify", src, out, "--complete")
        with pdf.open(out) as doc:
            pg = doc[0]
            # 检查黑底白字区（PDF y 165..210 -> view y 50..95）存在大量亮像素
            pix_w = pg.get_pixmap(dpi=144, clip=pdf.Rect(35, 55, 300, 92))
            pixels = pix_w.samples
            bright = sum(
                1
                for i in range(0, len(pixels), pix_w.n)
                if pixels[i] > 180 and pixels[i + 1] > 180 and pixels[i + 2] > 180
            )
            self.assertGreater(bright, 100, f"white text on black lost: bright={bright}")
            # 检查红描边区（PDF y ~110 -> view y 125..165）存在大量红色像素
            pix_r = pg.get_pixmap(dpi=144, clip=pdf.Rect(35, 125, 300, 165))
            pixels = pix_r.samples
            red = sum(
                1
                for i in range(0, len(pixels), pix_r.n)
                if pixels[i] > 180 and pixels[i + 1] < 90 and pixels[i + 2] < 90
            )
            self.assertGreater(red, 50, f"red stroke color lost: red={red}")

    def test_p1_05_alpha_zero_before_et_restores_visibility(self):
        extgs = b"/ExtGState << /GS1 << /Type /ExtGState /ca 1 /CA 1 >> /GS0 << /Type /ExtGState /ca 0 /CA 0 >> >>"
        stream = b"BT /GS1 gs /F1 14 Tf 45 180 Td (Visible text before fade) Tj /GS0 gs ET"
        src = self.base / "alpha.pdf"
        out = self.base / "alpha_out.pdf"
        src.write_bytes(make_single_page_pdf(stream, resources_extra=extgs))
        self.cmd(src, "--plan")
        b = json.loads(self.cmd(src, "--batch").stdout)
        self.cmd(src, "--apply", "-", action={"batch": b["batch"], "dst": {"1": "透明切换前可见正文"}})
        self.cmd(src, out)
        self.cmd("verify", src, out, "--complete")
        with pdf.open(out) as doc:
            pg = doc[0]
            pix = pg.get_pixmap(dpi=144, clip=pdf.Rect(35, 55, 320, 105))
            pixels = pix.samples
            ink = sum(
                1
                for i in range(0, len(pixels), pix.n)
                if pixels[i] < 220 or pixels[i + 1] < 220 or pixels[i + 2] < 220
            )
            self.assertGreater(ink, 100, f"translated text turned transparent: ink={ink}")

    def test_p1_06_for_further_references_not_treated_as_reference_tail(self):
        src = self.base / "long21.pdf"
        with pdf.open() as doc:
            for pno in range(1, 22):
                pg = doc.new_page(width=520, height=300)
                if pno == 1:
                    pg.insert_text((44, 55), "For further references", fontsize=12, fontname="helv")
                pg.insert_text(
                    (44, 95),
                    f"Page {pno} ordinary prose paragraph describing methods and experimental results in detail.",
                    fontsize=11,
                    fontname="helv",
                )
                pg.insert_text(
                    (44, 130),
                    f"Another normal body sentence on page {pno} discussing ablation studies and model scaling.",
                    fontsize=11,
                    fontname="helv",
                )
            doc.save(src)
        self.cmd(src, "--plan")
        b = json.loads(self.cmd(src, "--batch", "--brief").stdout)
        self.assertNotIn("keep_suggestion", b)
        # 即使显式 keep 正常正文，review 仍必须给出 check_keep 提示
        keep_ids = list(b["src"].keys())
        ap = json.loads(self.cmd(src, "--apply", "-", action={"batch": b["batch"], "keep": [int(x) for x in keep_ids]}).stdout)
        self.assertTrue(any(n["code"] == "check_keep" for n in ap.get("review", [])))

    def test_p2_02_uri_visible_label_not_hijacked_by_plain_url(self):
        src = self.base / "uri.pdf"
        out = self.base / "uri_out.pdf"
        with pdf.open() as doc:
            pg = doc.new_page(width=520, height=200)
            pg.insert_text((44, 70), "Code is on GitHub (https://github.com/org/repo).", fontsize=11, fontname="helv")
            gh = pg.search_for("GitHub")[0]
            pg.insert_link({"kind": pdf.LINK_URI, "uri": "https://github.com/org/repo", "from": gh})
            doc.save(src)

        self.cmd(src, "--plan")
        b = json.loads(self.cmd(src, "--batch").stdout)
        # 情况 1：译文同时保留 GitHub 与明文网址，热点必须落在 GitHub 而非明文网址
        self.cmd(
            src,
            "--apply",
            "-",
            action={"batch": b["batch"], "dst": {"1": "代码位于 GitHub（https://github.com/org/repo）。"}},
        )
        self.cmd(src, out)
        self.cmd("verify", src, out, "--complete")
        with pdf.open(out) as doc:
            pg = doc[0]
            links = pg.get_links()
            self.assertEqual(len(links), 1)
            hit_txt = pg.get_textbox(links[0]["from"]).strip()
            self.assertIn("GitHub", hit_txt)
            self.assertNotIn("https://", hit_txt)

        # 情况 2：译文仅保留 GitHub，无明文网址，仍应正常定位通过
        b2 = json.loads(self.cmd(src, "--batch", "--entries", "1").stdout)
        self.cmd(src, "--apply", "-", action={"batch": b2["batch"], "dst": {"1": "代码位于 GitHub。"}})
        self.cmd(src, out)
        self.cmd("verify", src, out, "--complete")

        # 情况 3（负例）：译文丢弃 GitHub 仅剩明文网址，绝不能静默错绑到明文网址
        b3 = json.loads(self.cmd(src, "--batch", "--entries", "1").stdout)
        self.cmd(
            src,
            "--apply",
            "-",
            action={"batch": b3["batch"], "dst": {"1": "代码位于 https://github.com/org/repo。"}},
        )
        self.cmd(src, out, ok=False)

    def test_p2_02_repeated_labels_are_distinct_or_blocked(self):
        src, out = self.base/"two.pdf", self.base/"two-out.pdf"
        with pdf.open() as doc:
            page = doc.new_page(width=520, height=220)
            page.insert_text((44,70), "GitHub GitHub", fontsize=11)
            boxes = page.search_for("GitHub")
            self.assertEqual(len(boxes),2)
            for i,box in enumerate(boxes):
                page.insert_link({"kind":pdf.LINK_URI, "uri":f"https://site.org/{i}", "from":box})
            doc.save(src)
        self.cmd(src,"--plan")
        def change(dst):
            token=json.loads(self.cmd(src,"--batch","--entries","1").stdout)["batch"]
            self.cmd(src,"--apply","-",action={"batch":token,"dst":{"1":dst}})
        change("甲 GitHub 乙 GitHub")
        self.cmd(src,out)
        self.cmd("verify",src,out,"--complete")
        with pdf.open(out) as doc:
            page=doc[0]
            hits=page.search_for("GitHub")
            by_uri={l["uri"]:l["from"] for l in page.get_links()}
            for i,box in enumerate(hits):
                center=(box.tl+box.br)/2
                self.assertIn(center,by_uri[f"https://site.org/{i}"])
                self.assertNotIn(center,by_uri[f"https://site.org/{1-i}"])
            # Simulate a previous build with a valid PDF hash but two overlapping hotspots.
            links=page.get_links()
            doc.xref_set_key(links[1]["xref"],"Rect",doc.xref_get_key(links[0]["xref"],"Rect")[1])
            bad=doc.tobytes()
        out.write_bytes(bad)
        report=Path(str(out)+".report.json")
        detail=json.loads(report.read_text("utf8"))
        detail["output_sha256"]=sha(out)
        report.write_text(json.dumps(detail),"utf8")
        result=self.cmd("verify",src,out,"--complete",ok=False)
        self.assertIn("URI",result.stdout)
        change("仅 GitHub")
        self.cmd(src,out,ok=False)

    def test_p2_03_base14_winansi_cafe_resume_euro(self):
        # Helvetica + WinAnsiEncoding，无 /Widths，含 é (0xE9) 与 € (0x80)
        stream = b"BT /F1 12 Tf 44 180 Td (caf\xe9 R\xe9sum\xe9 \x80100) Tj ET"
        src = self.base / "winansi.pdf"
        out = self.base / "winansi_out.pdf"
        src.write_bytes(make_single_page_pdf(stream))
        self.cmd(src, "--plan")
        b = json.loads(self.cmd(src, "--batch").stdout)
        self.assertEqual(b["src"]["1"], "café Résumé €100")
        self.cmd(src, "--apply", "-", action={"batch": b["batch"], "dst": {"1": "咖啡简历 100 欧元"}})
        self.cmd(src, out)
        self.cmd("verify", src, out, "--complete")
        with pdf.open(out) as doc:
            self.assertIn("咖啡简历", doc[0].get_text("text"))

    def test_p2_04_dual_unicode_same_gid_ttf_and_cff(self):
        for kind, is_cff in [("ttf", False), ("cff", True)]:
            with self.subTest(format=kind):
                font_path = self.base / f"shared_{kind}.{'otf' if is_cff else 'ttf'}"
                make_shared_gid_font(font_path, is_cff=is_cff)
                src = self.base / f"gid_{kind}.pdf"
                out = self.base / f"gid_{kind}_out.pdf"
                src.write_bytes(make_single_page_pdf(b"BT /F1 12 Tf 44 180 Td (Sample hyphen test) Tj ET"))
                env = {"PDFTRANS_SIMSUN": str(font_path), "PDFTRANS_SIMHEI": str(font_path)}
                self.cmd(src, "--plan", env=env)
                b = json.loads(self.cmd(src, "--batch", env=env).stdout)
                target_txt = "A-B\u2011C"
                sample=self.base / ("test-"+kind)
                self.cmd("font-test", font_path, target_txt, sample, env=env)
                with pdf.open(sample/"sample.pdf") as doc:
                    self.assertEqual(doc[0].get_text().strip(),target_txt)
                self.cmd(src, "--apply", "-", action={"batch": b["batch"], "dst": {"1": target_txt}}, env=env)
                self.cmd(src, out, env=env)
                self.cmd("verify", src, out, "--complete", env=env)
                with pdf.open(out) as doc:
                    extracted = doc[0].get_text("text").strip()
                    self.assertIn(target_txt, extracted, f"{kind} lost U+2011/U+002D: {extracted!r}")

    def test_p2_05_whole_page_preview_rejects_missing_and_stale_output(self):
        src = self.base / "prev.pdf"
        out = self.base / "prev_out.pdf"
        src.write_bytes(make_single_page_pdf(b"BT /F1 12 Tf 44 180 Td (Preview check) Tj ET"))
        self.cmd(src, "--plan")
        # 输出 PDF 不存在时整页预览必须报错，不得静默渲染原文
        self.cmd(src, self.base / "missing.pdf", "--preview", "1", ok=False)
        b = json.loads(self.cmd(src, "--batch").stdout)
        self.cmd(src, "--apply", "-", action={"batch": b["batch"], "dst": {"1": "预览校验"}})
        self.cmd(src, out)
        # 正常路径可预览译本
        pv = self.cmd(src, out, "--preview", "1")
        self.assertIn("p001.png", pv.stdout)
        # 计划修改后旧输出为过期译本，整页预览必须拒绝
        b2 = json.loads(self.cmd(src, "--batch", "--entries", "1").stdout)
        self.cmd(src, "--apply", "-", action={"batch": b2["batch"], "dst": {"1": "修改后预览"}})
        self.cmd(src, out, "--preview", "1", ok=False)

    def test_p2_06_linux_p5_elf_abi_verification(self):
        spec = importlib.util.spec_from_file_location("v5linux", LAB / "tools/verify_elf.py")
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)

        gnu_bin = self.base / "gnu_bin"
        gnu_bin.write_bytes(
            make_synthetic_elf64(62, interp=b"/lib64/ld-linux-x86-64.so.2", dt_needed=[b"libc.so.6", b"libm.so.6"])
        )
        musl_bin = self.base / "musl_bin"
        musl_bin.write_bytes(make_synthetic_elf64(62, interp=None, dt_needed=None))
        arm64_bin = self.base / "arm64_bin"
        arm64_bin.write_bytes(make_synthetic_elf64(183, interp=None, dt_needed=None))
        bad_dep_bin = self.base / "bad_dep_bin"
        bad_dep_bin.write_bytes(
            make_synthetic_elf64(62, interp=b"/lib64/ld-linux-x86-64.so.2", dt_needed=[b"libc.so.6", b"libmupdf.so.0"])
        )

        # GNU 二进制放进 --musl 路径必须被拒；正常 GNU 通过
        res_gnu = mod.verify_elf_abi(gnu_bin, is_musl=False)
        self.assertFalse(res_gnu["is_static"])
        with self.assertRaises(AssertionError):
            mod.verify_elf_abi(gnu_bin, is_musl=True)

        # 静态 musl 二进制：--musl 通过，误当 GNU 拒绝
        res_musl = mod.verify_elf_abi(musl_bin, is_musl=True)
        self.assertTrue(res_musl["is_static"])
        with self.assertRaises(AssertionError):
            mod.verify_elf_abi(musl_bin, is_musl=False)

        # 非 x86_64 架构与第三方 .so 依赖均拒绝
        with self.assertRaises(AssertionError):
            mod.verify_elf_abi(arm64_bin, is_musl=True)
        with self.assertRaises(AssertionError):
            mod.verify_elf_abi(bad_dep_bin, is_musl=False)

        for invalid in [gnu_bin.read_bytes()[:-1], musl_bin.read_bytes()[:64],
                        gnu_bin.read_bytes().replace(b"libm.so.6", b"libm.so.X")]:
            broken=self.base/"broken"
            broken.write_bytes(invalid)
            with self.assertRaises(AssertionError):
                mod.verify_elf_abi(broken,is_musl=False)

        # 若本地存在已归档的真实 musl 静态包，同时实测校验真实 ELF 二进制
        archived_musl = LAB / "output/linux-x64-musl/pdftrans-rust-lab-linux-x64-musl.tar.gz"
        if archived_musl.is_file():
            with tarfile.open(archived_musl, "r:gz") as tf:
                member = next(m for m in tf.getmembers() if m.name.endswith("/pdftrans-pro"))
                real_bin = self.base / "real_musl_bin"
                real_bin.write_bytes(tf.extractfile(member).read())
            real_res = mod.verify_elf_abi(real_bin, is_musl=True)
            self.assertTrue(real_res["is_static"])
            with self.assertRaises(AssertionError):
                mod.verify_elf_abi(real_bin, is_musl=False)

    def test_p3_01_split_contents_stream_roundtrip_and_malformed_guard(self):
        s1 = b"BT /F1 12 Tf 44 180 Td (Split across streams)"
        s2 = b" Tj ET"
        objs = [
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 260] "
            b"/Resources << /Font << /F1 6 0 R >> >> "
            b"/Contents [4 0 R 5 0 R] >>",
            f"<< /Length {len(s1)} >>\nstream\n".encode("ascii") + s1 + b"\nendstream",
            f"<< /Length {len(s2)} >>\nstream\n".encode("ascii") + s2 + b"\nendstream",
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        ]
        src = self.base / "split.pdf"
        src.write_bytes(build_raw_pdf(objs))
        initial = sha(src)
        out = self.base/"split-out.pdf"
        self.cmd(src, "--plan")
        b=json.loads(self.cmd(src,"--batch").stdout)
        self.assertEqual(b["src"], {"1":"Split across streams"})
        self.cmd(src,"--apply","-",action={"batch":b["batch"],"dst":{"1":"跨流译文"}})
        self.cmd(src,out)
        self.cmd("verify",src,out,"--complete")
        self.assertEqual(sha(src),initial)
        with pdf.open(out) as doc:
            self.assertIn("跨流译文",doc[0].get_text())
            self.assertNotIn("Split",doc[0].get_text())
        broken=self.base/"malformed.pdf"
        broken.write_bytes(src.read_bytes().replace(b"(Split",b"[Split"))
        p = self.cmd(broken, "--plan", ok=False)
        self.assertIn("split operands across /Contents streams", p.stderr)

    def test_p3_03_sign_flip_emits_review_warning(self):
        src = self.base / "sign.pdf"
        src.write_bytes(make_single_page_pdf(b"BT /F1 12 Tf 44 180 Td (Accuracy change -2.5% in range 1.2 - 2.5%) Tj ET"))
        self.cmd(src, "--plan")
        b = json.loads(self.cmd(src, "--batch").stdout)
        ap_bad = json.loads(
            self.cmd(src, "--apply", "-", action={"batch": b["batch"], "dst": {"1": "准确率变化 +2.5%，范围 1.2 至 2.5%"}}).stdout
        )
        self.assertTrue(any("-2.5%" in n.get("message", "") for n in ap_bad.get("review", [])))
        b2 = json.loads(self.cmd(src, "--batch", "--entries", "1").stdout)
        ap_ok = json.loads(
            self.cmd(src, "--apply", "-", action={"batch": b2["batch"], "dst": {"1": "准确率变化 -2.5%，范围 1.2 至 2.5%"}}).stdout
        )
        self.assertEqual(ap_ok.get("review", []), [])

    @unittest.skipIf(os.name == "nt", "Unix POSIX mode preservation test")
    def test_p2_01_unix_private_permissions_preserved(self):
        src = self.base / "priv.pdf"
        out = self.base / "priv_out.pdf"
        plan = self.base / "priv.jsonl"
        src.write_bytes(make_single_page_pdf(b"BT /F1 12 Tf 44 180 Td (Private text) Tj ET"))
        self.cmd(src, "--plan", "--plan-file", plan)
        os.chmod(plan, 0o600)
        b = json.loads(self.cmd(src, "--batch", "--plan-file", plan).stdout)
        self.cmd(src, "--apply", "-", "--plan-file", plan, action={"batch": b["batch"], "dst": {"1": "私密中文"}})
        self.assertEqual(stat.S_IMODE(plan.stat().st_mode), 0o600)
        self.assertEqual(stat.S_IMODE((self.base / "priv.jsonl.bak").stat().st_mode), 0o600)
        self.cmd(src, out, "--plan-file", plan)
        os.chmod(out, 0o600)
        b2 = json.loads(self.cmd(src, "--batch", "--entries", "1", "--plan-file", plan).stdout)
        self.cmd(src, "--apply", "-", "--plan-file", plan, action={"batch": b2["batch"], "dst": {"1": "私密中文二"}})
        self.cmd(src, out, "--plan-file", plan)
        self.assertEqual(stat.S_IMODE(out.stat().st_mode), 0o600)

    @unittest.skipIf(os.name == "nt", "Unix non-UTF-8 OsString argument test")
    def test_p3_02_non_utf8_arg_no_panic_101(self):
        p = subprocess.run([os.fsencode(EXE), b"bad_\xff.pdf", b"--plan"], cwd=self.base, capture_output=True)
        self.assertNotEqual(p.returncode, 0)
        self.assertNotEqual(p.returncode, 101)
        self.assertIn(b"cannot read source", p.stderr)
        src=self.base/os.fsdecode(b"paper_\xff.pdf")
        src.write_bytes(make_single_page_pdf(b"BT /F1 12 Tf 44 180 Td (Source text) Tj ET"))
        out=self.base/os.fsdecode(b"out_\xfe.pdf")
        plan=self.base/os.fsdecode(b"plan_\xfd.jsonl")
        action=self.base/os.fsdecode(b"action_\xfc.json")
        self.cmd(src,"--plan","--plan-file",plan)
        b=json.loads(self.cmd(src,"--batch","--plan-file",plan).stdout)
        action.write_text(json.dumps({"batch":b["batch"],"dst":{"1":"成功"}}),"utf8")
        self.cmd(src,"--apply",action,"--plan-file",plan)
        self.cmd(src,out,"--plan-file",plan)
        self.cmd("verify",src,out,"--plan-file",plan,"--complete")
        self.assertTrue(out.is_file())


if __name__ == "__main__":
    unittest.main(verbosity=2)
