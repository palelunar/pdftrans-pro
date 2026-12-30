"""One-page synthetic cases for author-year links and table-of-contents layout."""
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import pymupdf as pdf

LAB=Path(__file__).resolve().parents[1]
EXE=LAB/"engine/target/release"/("pdftrans-pro.exe" if os.name=="nt" else "pdftrans-pro")


def make(path, text, links):
    with pdf.open() as doc:
        pg=doc.new_page(width=490,height=210)
        pg.insert_text((44,71),text,fontsize=11,fontname="helv")
        destinations=set()
        actions=[]
        for name, needles in links.items():
            for label in needles:
                boxes=pg.search_for(label)
                if not boxes:
                    raise ValueError(label)
                for rect in boxes:
                    pg.insert_link({"kind":pdf.LINK_URI,"uri":"https://example.org/","from":rect})
                    actions.append(name)
            destinations.add(name)
        pg=doc.reload_page(pg)
        annots=pg.get_links()
        if len(annots)!=len(actions):
            raise ValueError("unexpected annotation count")
        for annot,key in zip(annots,actions):
            doc.xref_set_key(annot["xref"],"A",f"<</S/GoTo /D ({key})>>")
        body=" ".join(f"/{name} [{pg.xref} 0 R /Fit]" for name in sorted(destinations))
        doc.xref_set_key(doc.pdf_catalog(),"Dests","<<"+body+">>")
        doc.save(path)


class AcademicLinks(unittest.TestCase):
    def setUp(self):
        (LAB/"tmp").mkdir(exist_ok=True)
        temp=tempfile.TemporaryDirectory(dir=LAB/"tmp")
        self.addCleanup(temp.cleanup)
        self.base=Path(temp.name)
        self.src=self.base/"source.pdf"
        self.out=self.base/"out.pdf"

    def cmd(self,*args,action=None,ok=True):
        p=subprocess.run([EXE,*args],cwd=self.base,timeout=25,capture_output=True,text=True,encoding="utf8",
                         input=json.dumps(action) if action else None)
        self.assertEqual(p.returncode==0,ok,p.stderr[:300])
        return p.stdout

    def apply(self,translation):
        self.cmd(self.src,"--plan")
        b=json.loads(self.cmd(self.src,"--batch"))
        self.assertEqual(len(b["src"]),1)
        self.cmd(self.src,"--apply","-",action={"batch":b["batch"],"dst":{"1":translation}})

    def test_repeat(self):
        make(self.src,"See Doe et al. [2022] and again Doe et al. [2022] for details.",
             {"cite.repeat":["Doe et al.","2022"]})
        self.apply("见 Doe et al. [2022]，另见 Doe et al. [2022]。")
        self.cmd(self.src,self.out)
        self.cmd("verify",self.src,self.out,"--complete")
        with pdf.open(self.out) as doc:
            page=doc[0]
            links=page.get_links()
            self.assertEqual(len(links),2)
            self.assertTrue(all("2022" in page.get_textbox(l["from"]) for l in links))
            self.assertTrue(all(l["page"]==0 for l in links))
            self.assertLess(links[0]["from"].x1,links[1]["from"].x0)
        # Two source occurrences cannot be collapsed to a single visible reference.
        before=self.out.read_bytes()
        b=json.loads(self.cmd(self.src,"--batch","--entries","1"))
        self.cmd(self.src,"--apply","-",action={"batch":b["batch"],"dst":{"1":"只有 Doe et al. [2022]。"}})
        self.cmd(self.src,self.out,ok=False)
        self.assertEqual(self.out.read_bytes(),before)

    def test_toc(self):
        text="1 Overview of models" + " ."*23 + " 14"
        make(self.src,text,{"section.1":["1 Overview of models"]})
        self.apply("1 模型概述"+" ."*23+" 14")
        self.cmd(self.src,self.out)
        self.cmd("verify",self.src,self.out,"--complete")
        with pdf.open(self.src) as a,pdf.open(self.out) as b:
            before,after=a[0],b[0]
            self.assertAlmostEqual(before.search_for("14")[0].x1,after.search_for("14")[0].x1,delta=0.15)
            hit=after.get_links()[0]
            self.assertIn("模型概述",after.get_textbox(hit["from"]))
            self.assertNotIn("14",after.get_textbox(hit["from"]))

    def test_roman_sections_tables_and_dotted_spaced_footnote(self):
        with pdf.open() as doc:
            pg=doc.new_page(width=560,height=240)
            pg.insert_text((44,60),"See Section II, Section III, Section IV, Section V, Section VI, and Section VII",fontsize=11,fontname="helv")
            pg.insert_text((44,74),"together with Section IV-B, as well as Table I, Table V, and Table X in detail.",fontsize=11,fontname="helv")
            pg.insert_text((44,120),"This smaller tuned model surpasses GPT-4",fontsize=11,fontname="helv")
            end_x=pg.search_for("GPT-4")[0].x1
            pg.insert_text((end_x+1.5,115.5),"2",fontsize=7.2,fontname="helv")
            pg.insert_text((end_x+6.0,120),".",fontsize=11,fontname="helv")
            fn_box=pg.search_for("2")[0] | pg.search_for(".")[-1]
            specs=[
                ("section.2",pg.search_for("II")[0]),
                ("section.3",pg.search_for("III")[0]),
                ("section.4",pg.search_for("IV")[0]),
                ("section.5",pg.search_for("V")[1]),
                ("section.6",pg.search_for("VI")[0]),
                ("section.7",pg.search_for("VII")[0]),
                ("subsection.4.2",pg.search_for("IV-B,")[0]),
                ("table.caption.3",pg.search_for("I,")[-1]),
                ("table.caption.48",pg.search_for("V,")[-1]),
                ("table.caption.53",pg.search_for("X ")[0]),
                ("Hfootnote.2",fn_box),
            ]
            for _,rect in specs:
                pg.insert_link({"kind":pdf.LINK_URI,"uri":"https://example.org/","from":rect})
            pg=doc.reload_page(pg)
            annots=pg.get_links()
            self.assertEqual(len(annots),len(specs))
            for annot,(key,_) in zip(annots,specs):
                doc.xref_set_key(annot["xref"],"A",f"<</S/GoTo /D ({key})>>")
            dests=sorted({key for key,_ in specs})
            body=" ".join(f"/{name} [{pg.xref} 0 R /Fit]" for name in dests)
            doc.xref_set_key(doc.pdf_catalog(),"Dests","<<"+body+">>")
            doc.save(self.src)

        self.cmd(self.src,"--plan")
        b=json.loads(self.cmd(self.src,"--batch"))
        self.assertEqual(len(b["src"]),2)
        self.cmd(self.src,"--apply","-",action={
            "batch":b["batch"],
            "dst":{
                "1":"第 II 节、第 III 节、第 IV 节、第 V 节、第 VI 节、第 VII 节、第 IV-B 节，以及表 I、表 V、表 X。",
                "2":"该模型表现可超越 GPT-4 2。",
            },
        })
        self.cmd(self.src,self.out)
        self.cmd("verify",self.src,self.out,"--complete")
        with pdf.open(self.out) as doc:
            page=doc[0]
            links=page.get_links()
            by_dest={}
            for l in links:
                dest=l.get("nameddest")
                by_dest[dest]=by_dest.get(dest,"")+page.get_textbox(l["from"]).strip()
            self.assertEqual(len(by_dest),11)
            self.assertIn("II",by_dest["section.2"])
            self.assertNotIn("III",by_dest["section.2"])
            self.assertIn("V",by_dest["section.5"])
            self.assertNotIn("VI",by_dest["section.5"])
            self.assertIn("IV-B",by_dest["subsection.4.2"])
            self.assertIn("I",by_dest["table.caption.3"])
            self.assertIn("V",by_dest["table.caption.48"])
            self.assertIn("X",by_dest["table.caption.53"])
            self.assertIn("2",by_dest["Hfootnote.2"])
            self.assertNotIn("4",by_dest["Hfootnote.2"])
            fn_spans=[s for b in page.get_text("dict")["blocks"] for l in b.get("lines",[])
                      for s in l["spans"] if s["text"].strip()=="2"]
            self.assertEqual(len(fn_spans),1)
            self.assertLess(fn_spans[0]["size"],9.0)


if __name__=="__main__":
    unittest.main(verbosity=2)
