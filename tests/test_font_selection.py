"""Offline test of TTC face selection; fonts are generated, not redistributed."""
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib import TTCollection

LAB = Path(__file__).resolve().parents[1]
BIN = LAB / "engine/target/release" / ("pdftrans-pro.exe" if os.name == "nt" else "pdftrans-pro")


def sample_face(region, weight):
    style = "Bold" if weight == 700 else "Regular"
    family = f"Probe CJK {region}"
    fb = FontBuilder(1000, isTTF=True)
    mapping = {ord(c): f"g{ord(c)}" for c in "汉简替换共享文字"}
    order = [".notdef", *mapping.values()]
    fb.setupGlyphOrder(order)
    fb.setupCharacterMap(mapping)
    glyphs = {}
    for glyph in order:
        pen = TTGlyphPen(None)
        pen.moveTo((90, 50))
        pen.lineTo((500, 700))
        pen.lineTo((850, 50))
        pen.closePath()
        glyphs[glyph] = pen.glyph()
    fb.setupGlyf(glyphs)
    fb.setupHorizontalMetrics({name: (1000, 90) for name in order})
    fb.setupHorizontalHeader(ascent=850, descent=-150)
    fb.setupNameTable(dict(familyName=family, styleName=style, fullName=family+" "+style,
                           psName="ProbeCJK"+region+"-"+style))
    fb.setupOS2(sTypoAscender=850, sTypoDescender=-150, usWinAscent=850, usWinDescent=150,
                usWeightClass=weight)
    fb.setupPost()
    return fb.font


class CollectionTest(unittest.TestCase):
    def test_preferred_language_and_explicit_index(self):
        (LAB/"tmp").mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=LAB/"tmp") as raw:
            root = Path(raw)
            ttc = root / "probe.ttc"
            fonts = TTCollection()
            fonts.fonts = [sample_face("JP",400), sample_face("SC",700),
                           sample_face("TC",400), sample_face("SC",400)]
            fonts.save(ttc)
            env = {k:v for k,v in os.environ.items() if not k.startswith("PDFTRANS_")}
            env.update(PDFTRANS_SIMSUN=str(ttc),PDFTRANS_SIMHEI=str(ttc))

            def run(*args, expect=0):
                p = subprocess.run([BIN,*args],env=env,cwd=root,encoding="utf8",
                                   capture_output=True,timeout=30)
                self.assertEqual(p.returncode,expect,p.stderr)
                return p

            run("fixture","f")
            plan = root / "f/plan.jsonl"
            rows = [json.loads(s) for s in plan.read_text("utf8").splitlines()]
            rows[2]["style"] = "heading"
            plan.write_text("".join(json.dumps(r)+"\n" for r in rows),"utf8")
            args = ("rewrite","f/fixture.pdf","1","f/plan.jsonl")
            def used(name):
                data = json.loads((root/name/"report.json").read_text("utf8"))
                return sorted(f["face_index"] for f in data["fonts_embedded"])

            run(*args,"auto","--font",ttc,"--heading-font",ttc,"--no-fallback")
            self.assertEqual(used("auto"),[1,3])
            env.update(PDFTRANS_SIMSUN_INDEX="0",PDFTRANS_SIMHEI_INDEX="2")
            run(*args,"override","--font",ttc,"--heading-font",ttc,"--no-fallback")
            self.assertEqual(used("override"),[0,2])
            run(*args,"manual","--font",ttc,"--heading-font",ttc,"--no-fallback",
                "--font-index","3","--heading-font-index","1")
            self.assertEqual(used("manual"),[1,3])

            # 同文件同 face_index（例如显式指定相同索引或单字重 wqy-zenhei.ttc）不得重复嵌入两份子集
            env.update(PDFTRANS_SIMSUN_INDEX="0",PDFTRANS_SIMHEI_INDEX="0")
            run(*args,"same_idx","--font",ttc,"--heading-font",ttc,"--no-fallback")
            self.assertEqual(used("same_idx"),[0])

            # 仅含单一 Regular 字形的 .ttc（模拟极简 Linux 仅装 wqy-zenhei.ttc）在 rewrite 与 build 中均不重复嵌入
            single = root / "single.ttc"
            single_col = TTCollection()
            single_col.fonts = [sample_face("SC", 400)]
            single_col.save(single)
            env.pop("PDFTRANS_SIMSUN_INDEX", None)
            env.pop("PDFTRANS_SIMHEI_INDEX", None)
            env.update(PDFTRANS_SIMSUN=str(single), PDFTRANS_SIMHEI=str(single))
            run(*args,"single_rewrite","--no-fallback")
            self.assertEqual(used("single_rewrite"),[0])

            # 验证 workflow build（src/workflow/build.rs::fonts）同文件同 face_index 去重，且 .otc 多字重集合自动分离标题/正文
            otc = root / "probe.otc"
            fonts.save(otc)
            run("fixture","wf")
            pdf_in = root / "wf/fixture.pdf"
            run(pdf_in,"--plan")
            batch = json.loads(run(pdf_in,"--batch","--brief").stdout)
            ids = [int(k) for k in batch["src"]]
            dst = {"1": "汉字替换", "6": "简字共享文字"}
            keep = [i for i in ids if str(i) not in dst]
            p_apply = subprocess.run(
                [BIN, pdf_in, "--apply", "-"],
                env=env,
                cwd=root,
                input=json.dumps({"batch": batch["batch"], "dst": dst, "keep": keep}, ensure_ascii=False),
                encoding="utf8",
                capture_output=True,
                timeout=30,
            )
            self.assertEqual(p_apply.returncode, 0, p_apply.stderr)
            run(pdf_in, root / "single_build.pdf")
            build_rep = json.loads((root / "single_build.pdf.report.json").read_text("utf8"))
            build_faces = [(f["font_path"], f["face_index"]) for pg in build_rep["pages"] for f in pg["fonts_embedded"]]
            self.assertEqual(build_faces, [(str(single), 0)])

            env.update(PDFTRANS_SIMSUN=str(otc), PDFTRANS_SIMHEI=str(otc))
            run(pdf_in, root / "otc_build.pdf")
            otc_rep = json.loads((root / "otc_build.pdf.report.json").read_text("utf8"))
            otc_indices = sorted(f["face_index"] for pg in otc_rep["pages"] for f in pg["fonts_embedded"])
            self.assertEqual(otc_indices, [1, 3])

            env.update(PDFTRANS_SIMSUN=str(ttc), PDFTRANS_SIMHEI=str(ttc), PDFTRANS_SIMSUN_INDEX="10")
            run(*args,"invalid","--font",ttc,"--no-fallback",expect=1)
            self.assertFalse((root/"invalid/out.pdf").exists())


if __name__ == "__main__":
    unittest.main(verbosity=2)
