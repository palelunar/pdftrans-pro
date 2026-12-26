"""Small end-to-end regressions for the single-plan workflow."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import pymupdf

SCRIPTS = Path(__file__).resolve().parents[1] / 'pdftrans-pro/scripts'
sys.path.insert(0, str(SCRIPTS))
from pdftrans import wrap_lines, norm


class TranslationTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='pdftrans-')
        self.root = Path(self.temp.name)
        self.source, self.output = self.root / 'source.pdf', self.root / 'out.pdf'
        self.plan = self.root / 'source.pdf.pdftrans/plan.jsonl'
        font = self.root / 'font.bin'
        font.write_bytes(pymupdf.Font('helv').buffer)
        self.env = dict(os.environ, PDFTRANS_SIMSUN=str(font), PDFTRANS_SIMHEI=str(font), PYTHONDONTWRITEBYTECODE='1')
        self.make_pdf(self.source)

    def tearDown(self):
        self.temp.cleanup()

    def make_pdf(self, path, pages=1, image_color=50):
        with pymupdf.open() as doc:
            for _ in range(pages):
                page = doc.new_page(width=400, height=500)
                page.insert_text((40, 60), 'A source title', fontsize=16)
                page.insert_text((40, 110), 'Original paragraph on the first line.\nMore details on a second line.', fontsize=11)
                page.insert_text((40, 180), '123.45', fontsize=10)
                pix = pymupdf.Pixmap(pymupdf.csRGB, pymupdf.IRect(0, 0, 10, 10))
                pix.clear_with(image_color)
                page.insert_image(pymupdf.Rect(40, 210, 100, 270), pixmap=pix)
            doc.save(path)

    def run_script(self, name, *args, success=True, stdin=None):
        result = subprocess.run([sys.executable, '-B', '-X', 'utf8', str(SCRIPTS/name), *map(str, args)],
                                env=self.env, input=stdin, capture_output=True, text=True, encoding='utf-8', timeout=30)
        self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
        return result

    def prepare(self):
        self.run_script('pdftrans.py', self.source, '--plan')
        rows = [json.loads(line) for line in self.plan.read_text(encoding='utf-8').splitlines()]
        rows[1]['dst'] = 'Translated title'
        self.save(rows)
        return rows

    def save(self, rows):
        self.plan.write_text(''.join(json.dumps(row) + '\n' for row in rows), encoding='utf-8')

    def test_translate_preview_and_overlay_preserve_source(self):
        digest = hashlib.sha256(self.source.read_bytes()).hexdigest()
        self.prepare()
        self.run_script('pdftrans.py', self.source, self.output)
        self.run_script('verify.py', self.source, self.output)
        with pymupdf.open(self.output) as doc:
            self.assertIn('Translated title', doc[0].get_text())
            self.assertIn('Original paragraph', doc[0].get_text())
            self.assertIn('123.45', doc[0].get_text())
        self.run_script('pdftrans.py', self.source, self.output, '--overlay')
        with pymupdf.open(self.output) as doc:
            self.assertIn('A source title', doc[0].get_text())
            self.assertIn('Translated title', doc[0].get_text())
        self.assertEqual(hashlib.sha256(self.source.read_bytes()).hexdigest(), digest)
        self.run_script('pdftrans.py', self.source, self.source, success=False)

    def test_replanning_keeps_work_and_rejects_wrong_source(self):
        self.prepare()
        before = self.plan.read_bytes()
        self.run_script('pdftrans.py', self.source, '--plan')
        self.assertEqual(self.plan.read_bytes(), before)
        self.make_pdf(self.source, pages=2)
        self.run_script('pdftrans.py', self.source, '--plan', success=False)
        self.assertEqual(self.plan.read_bytes(), before)

    def test_unfittable_entry_retains_original_and_is_reported(self):
        rows = self.prepare()
        rows[2]['dst'] = 'Far too much text. ' * 100
        self.save(rows)
        self.run_script('pdftrans.py', self.source, self.output)
        report = json.loads(Path(str(self.output)+'.report.json').read_text(encoding='utf-8'))
        self.assertEqual(len(report['issues']), 1)
        with pymupdf.open(self.output) as doc:
            self.assertIn('Original paragraph', doc[0].get_text())
            self.assertIn('Translated title', doc[0].get_text())
        self.run_script('verify.py', self.source, self.output, success=False)

    def test_short_cell_uses_original_baseline(self):
        with pymupdf.open(self.source) as doc:
            page = doc[0]
            page.insert_text((150, 300), 'Pre', fontsize=4.98)
            rect = page.search_for('Pre')[0]
            small = self.root/'small.pdf'
            doc.save(small)
        self.source = small
        self.plan = Path(str(small)+'.pdftrans/plan.jsonl')
        rows = self.prepare()
        rows.append({'p': 1, 'type': 'RECT', 'rect': [rect.x0, rect.y0, rect.x1, rect.y0+4.98],
                     'size': 4.98, 'dst': 'X'})
        self.save(rows)
        self.run_script('pdftrans.py', self.source, self.output)
        report = json.loads(Path(str(self.output)+'.report.json').read_text(encoding='utf-8'))
        self.assertFalse(report['issues'], report)
        with pymupdf.open(self.output) as doc:
            self.assertIn('X', doc[0].get_text())
            self.assertNotIn('Pre', doc[0].get_text())

    def test_validation_catches_page_loss_range_and_image_change(self):
        self.make_pdf(self.source, pages=2)
        self.make_pdf(self.output)
        self.run_script('verify.py', self.source, self.output, success=False)
        self.run_script('verify.py', self.source, self.source, '--pages', '2-1', success=False)
        self.make_pdf(self.source)
        self.make_pdf(self.output, image_color=200)
        self.run_script('verify.py', self.source, self.output, success=False)
        report = json.loads(Path(str(self.output)+'.report.json').read_text(encoding='utf-8'))
        self.assertTrue(any('图片' in issue['message'] for issue in report['verification']['issues']))

    def test_only_the_selected_plan_is_read(self):
        self.prepare()
        extra = self.plan.parent/'translations'
        extra.mkdir()
        (extra/'old.jsonl').write_text('{"p":1,"b":0,"dst":"Unwanted stale translation"}',encoding='utf-8')
        self.run_script('pdftrans.py', self.source, self.output)
        with pymupdf.open(self.output) as doc:
            self.assertIn('Translated title', doc[0].get_text())
            self.assertNotIn('Unwanted', doc[0].get_text())

    def test_cjk_wrap_keeps_punctuation_words_and_citations(self):
        font = pymupdf.Font('china-s')
        text = '方法采用（CSA）结构，参考[10]和[1, 3–5]。English words 不应逐字拆开；验证中文断行。'
        lines = wrap_lines(text, font, 10, 90)
        self.assertEqual(norm(''.join(lines)), norm(text))
        for token in ('（CSA）', '[10]', '[1, 3–5]', 'English', 'words'):
            self.assertTrue(any(token in line for line in lines), (token, lines))
        self.assertTrue(all(font.text_length(line, fontsize=10) <= 90.01 for line in lines))
        self.assertTrue(all(not line.startswith(tuple('，。；）]')) and not line.endswith(tuple('（[')) for line in lines))

    def test_merge_list_and_preview_preserve_completed_work(self):
        rows = self.prepare()
        original = self.plan.read_bytes()
        self.run_script('pdftrans.py', self.source, '--merge', '1', '0-1', success=False)
        self.assertEqual(self.plan.read_bytes(), original)
        self.run_script('pdftrans.py', self.source, self.output)
        with pymupdf.open(self.output) as doc:
            for text in ('Translated title', 'Original paragraph', 'More details', '123.45'):
                self.assertIn(text, doc[0].get_text())
        rows[2]['dst'] = 'Translated paragraph'
        self.save(rows)
        original = self.plan.read_bytes()
        self.run_script('pdftrans.py', self.source, '--merge', '1', '0-1')
        rows = [json.loads(line) for line in self.plan.read_text(encoding='utf-8').splitlines()]
        merged = next(r for r in rows if r.get('blocks') == [0, 1])
        self.assertEqual(merged['dst'], 'Translated title\nTranslated paragraph')
        self.assertFalse(any(r.get('b') in (0, 1) for r in rows))
        self.assertEqual(Path(str(self.plan)+'.bak').read_bytes(), original)
        result = self.run_script('pdftrans.py', self.source, '--list', '--pending', '--pages', '1')
        self.assertNotIn('Translated title', result.stdout)
        self.run_script('pdftrans.py', self.source, '--preview', '1')
        self.assertTrue(Path(str(self.source)+'.preview/p001.png').exists())

    def batch(self, *opts):
        return json.loads(self.run_script('pdftrans.py', self.source, '--batch', *opts).stdout)

    def apply_batch(self, batch, success=True, **changes):
        return self.run_script('pdftrans.py', self.source, '--apply', '-', success=success,
                               stdin=json.dumps(dict(batch=batch['batch'], **changes)))

    def test_batch_partial_retry_scope_and_keep(self):
        self.prepare()
        first = self.batch('--limit', '10')
        self.assertEqual(list(first['src']), ['2'])
        original = self.plan.read_bytes()
        self.apply_batch(first, dst={'2':'Changed', '3':'Out of scope'}, success=False)
        self.apply_batch(first, dst={'2':'Conflict'}, keep=[2], success=False)
        self.assertEqual(self.plan.read_bytes(), original)
        self.apply_batch(first, dst={'2':'Translated paragraph'})
        self.apply_batch(first, dst={'2':'Old patch'}, success=False)
        second = self.batch()
        self.assertEqual(second['src'], {'3':'123.45'})
        self.apply_batch(second, keep=[3])
        self.assertFalse(self.batch()['src'])
        self.run_script('pdftrans.py', self.source, self.output)
        self.run_script('verify.py', self.source, self.output, '--complete')
        with pymupdf.open(self.output) as doc:
            self.assertIn('123.45', doc[0].get_text())
            self.assertIn('Translated paragraph', doc[0].get_text())

    def test_batch_cells_have_unique_ids_and_rollback(self):
        self.prepare()
        self.run_script('pdftrans.py', self.source, '--cells', '1', '1')
        batch = self.batch()
        self.assertEqual(len(batch['src']), 3)
        self.apply_batch(batch, dst={'2':'First', '3':'Second'}, keep=[4])
        repair = self.batch('--entries', '3')
        self.apply_batch(repair, fallback={'3':'unsafe math'})
        self.run_script('pdftrans.py', self.source, self.output)
        with pymupdf.open(self.output) as doc:
            self.assertIn('First', doc[0].get_text())
            self.assertIn('More details', doc[0].get_text())
        self.run_script('verify.py', self.source, self.output, '--complete', success=False)
        self.assertEqual(self.report()['fallback'][0]['entry'], 3)
        self.run_script('pdftrans.py', self.source, self.output, '--preview', '--entries', '3')
        self.assertEqual(len(list(Path(str(self.output)+'.preview').glob('*.png'))), 2)

    def report(self):
        return json.loads(Path(str(self.output)+'.report.json').read_text(encoding='utf-8'))

    def test_verify_coverage_and_stale_reports(self):
        rows = self.prepare()
        self.run_script('pdftrans.py', self.source, self.output)
        self.run_script('verify.py', self.source, self.output, '--complete', success=False)
        self.assertEqual(self.report()['coverage']['pending'], 2)
        rows[2].update(p=99, dst='Invalid')
        self.save(rows)
        self.run_script('verify.py', self.source, self.output, success=False)
        self.assertTrue(self.report()['verification']['issues'])
        self.run_script('pdftrans.py', self.source, self.output)
        self.run_script('verify.py', self.source, self.output, success=False)
        self.assertIn('页码', str(self.report()['verification']['issues']))

    def test_partial_check_does_not_replace_full_result(self):
        self.prepare()
        self.run_script('pdftrans.py', self.source, self.output)
        self.run_script('verify.py', self.source, self.output)
        whole = self.report()['verification']
        self.run_script('verify.py', self.source, self.output, '--pages', '1')
        self.assertEqual(self.report()['verification'], whole)
        self.assertIn('partial_verification', self.report())
        self.run_script('verify.py', self.source, self.output, '--plan-file', self.root/'missing',
                        '--complete', success=False)
        self.assertFalse(self.report()['verification']['plan_checked'])

    def test_span_accepts_its_original_block_source(self):
        rows = self.prepare()
        rows[2].update(type='SPAN', s=0, dst='Translated span')
        self.save(rows)
        self.run_script('pdftrans.py', self.source, self.output)
        self.run_script('verify.py', self.source, self.output)
        with pymupdf.open(self.output) as doc:
            self.assertIn('Translated span', doc[0].get_text())
            self.assertIn('More details', doc[0].get_text())

    def test_parts_validate_before_commit_and_preserve_other_runs(self):
        self.prepare()
        batch = self.batch()
        before = self.plan.read_bytes()
        self.apply_batch(batch, parts={'2':[[0,1,'Crosses lines']]}, success=False)
        self.assertEqual(before, self.plan.read_bytes())
        self.apply_batch(batch, parts={'2':[[0,0,'Shorter line']]}, keep=[3])
        self.run_script('pdftrans.py', self.source, self.output)
        self.run_script('verify.py', self.source, self.output, '--complete')
        with pymupdf.open(self.output) as doc:
            self.assertIn('Shorter line', doc[0].get_text())
            self.assertIn('More details', doc[0].get_text())

    def test_duplicate_keys_and_wrong_plan_are_not_accepted(self):
        self.prepare()
        batch = self.batch()
        before = self.plan.read_bytes()
        payload = '{"batch":"%s","dst":{"2":"one","2":"two"}}' % batch['batch']
        self.run_script('pdftrans.py', self.source, '--apply', '-', success=False, stdin=payload)
        self.assertEqual(before, self.plan.read_bytes())
        self.make_pdf(self.source, pages=2)
        self.apply_batch(batch, keep=[2], success=False)
        self.assertEqual(before, self.plan.read_bytes())

    def test_unsafe_combining_slash_preserves_source(self):
        rows = self.prepare()
        rows[2]['dst'] = 'j\u0338 = i'
        self.save(rows)
        self.run_script('pdftrans.py', self.source, self.output)
        self.assertEqual(self.report()['issues'][0]['entry'], 2)
        with pymupdf.open(self.output) as doc:
            self.assertIn('Original paragraph', doc[0].get_text())

    def test_relocate_links_only_on_unique_label(self):
        other = self.root/'linked.pdf'
        with pymupdf.open(self.source) as doc:
            page = doc[0]
            page.insert_link({'kind':pymupdf.LINK_URI, 'uri':'https://example.org',
                              'from':page.search_for('title')[0]})
            doc.save(other)
        self.source = other
        self.plan = Path(str(other)+'.pdftrans/plan.jsonl')
        rows = self.prepare()
        self.run_script('pdftrans.py', self.source, self.output)
        self.run_script('verify.py', self.source, self.output)
        with pymupdf.open(self.output) as doc:
            page = doc[0]
            link, = page.get_links()
            self.assertEqual(link['uri'], 'https://example.org')
            self.assertTrue(link['from'].intersects(page.search_for('title')[0]))
        rows[1]['dst'] = 'title title'
        self.save(rows)
        self.run_script('pdftrans.py', self.source, self.output)
        self.assertEqual(len(self.report()['links']['lost']), 1)
        self.run_script('verify.py', self.source, self.output, success=False)

    def test_column_shares_height_but_does_not_cross_graphic(self):
        for anchored in (False, True):
            self.source = self.root/f'column{anchored}.pdf'
            self.plan = Path(str(self.source)+'.pdftrans/plan.jsonl')
            with pymupdf.open() as doc:
                page = doc.new_page(width=320, height=450)
                for top in (50, 98):
                    page.insert_text((30, top), 'A paragraph with a fixed width.\n'*3, fontsize=11)
                if anchored:
                    page.draw_line((30, 88), (168, 88))
                doc.save(self.source)
            rows = self.prepare()
            self.assertEqual(len(rows), 3)
            rows[1]['dst'] = 'Short'
            rows[2]['dst'] = 'A paragraph with a fixed width.\n'*3 + 'Final line'
            self.save(rows)
            self.run_script('pdftrans.py', self.source, self.output)
            self.run_script('verify.py', self.source, self.output, '--complete')
            with pymupdf.open(self.output) as doc:
                sizes = [sp['size'] for b in doc[0].get_text('dict')['blocks']
                         for line in b['lines'] for sp in line['spans']]
                if anchored:
                    self.assertLess(min(sizes), 10.95)
                else:
                    self.assertAlmostEqual(min(sizes), 11, places=1)
                    boxes = self.report()['translation_rects']
                    self.assertLess(boxes['1'][3], boxes['2'][1])

    def test_output_replaced_after_build_fails_verification(self):
        self.prepare()
        self.run_script('pdftrans.py', self.source, self.output)
        self.output.write_bytes(self.source.read_bytes())
        self.run_script('verify.py', self.source, self.output, success=False)
        self.assertIn('output_sha256', str(self.report()['verification']['issues']))

    def test_trim_erase_box_at_retained_numeric_label(self):
        rows = self.prepare()
        with pymupdf.open(self.source) as doc:
            page = doc[0]
            first = page.search_for('Original paragraph on the first line.')[0]
            label = page.search_for('123.45')[0]
        rows[2].update(type='RECT', rect=[first.x0, first.y0, first.x1, label.y0+1.3], dst='Short')
        rows[3]['status'] = 'skip'
        self.save(rows)
        self.run_script('pdftrans.py', self.source, self.output)
        self.run_script('verify.py', self.source, self.output, '--complete')
        with pymupdf.open(self.output) as doc:
            self.assertIn('123.45', doc[0].get_text())

    def test_scoped_verification_and_pending_items(self):
        self.make_pdf(self.source, pages=2)
        self.prepare()
        batch = self.batch('--pages', '1')
        self.apply_batch(batch, keep='2-3')
        self.assertEqual(set(self.batch()['src']), {'4', '5', '6'})
        self.run_script('pdftrans.py', self.source, self.output)
        self.run_script('verify.py', self.source, self.output, '--complete', '--pages', '1')
        self.run_script('verify.py', self.source, self.output, '--complete', success=False)
        self.assertEqual(self.report()['verification']['coverage']['pending'], 3)

    def test_deleted_plan_entry_cannot_claim_full_coverage(self):
        rows = self.prepare()
        rows[2]['status'] = 'skip'
        self.save(rows[:-1])
        self.run_script('pdftrans.py', self.source, self.output)
        self.run_script('verify.py', self.source, self.output, '--complete', success=False)
        self.assertIn('未覆盖', str(self.report()['verification']['issues']))

    def test_structure_only_is_distinct_from_completed(self):
        self.make_pdf(self.output)
        result = self.run_script('verify.py', self.source, self.output)
        self.assertIn('STRUCTURE_ONLY', result.stdout)
        self.run_script('verify.py', self.source, self.output, '--complete', success=False)

    def test_merge_and_split_invalidate_old_ids(self):
        self.prepare()
        original = self.batch()
        self.run_script('pdftrans.py', self.source, '--cells', '1', '1')
        split_plan = self.plan.read_bytes()
        self.apply_batch(original, dst={'2':'Stale'}, success=False)
        self.assertEqual(self.plan.read_bytes(), split_plan)

    def test_numeric_citation_distinct_from_metrics(self):
        from pdfguard import anchors
        text = '211.2[2,12]9.1'
        bounds = anchors('2', {'nameddest':'cite.xyz'}, [(c, None) for c in text])
        self.assertEqual(bounds, [(6, 7)])

    def test_formula_number_remains_if_first_line_is_excluded(self):
        self.source = self.root/'formula.pdf'
        self.plan = Path(str(self.source)+'.pdftrans/plan.jsonl')
        with pymupdf.open() as doc:
            page = doc.new_page(width=320, height=450)
            page.insert_text((30, 60), '(2)\nFirst part of prose.\nFinal part of prose.', fontsize=11)
            doc.save(self.source)
        self.run_script('pdftrans.py', self.source, '--plan')
        self.apply_batch(self.batch(), parts={'1':[[1,2,'Shorter prose']]})
        self.run_script('pdftrans.py', self.source, self.output)
        self.run_script('verify.py', self.source, self.output, '--complete')
        with pymupdf.open(self.output) as doc:
            self.assertIn('(2)', doc[0].get_text())
            self.assertIn('Shorter prose', doc[0].get_text())

    def test_rotated_label_inside_rect_is_preserved_and_reported(self):
        other = self.root/'rotated.pdf'
        with pymupdf.open(self.source) as doc:
            doc[0].insert_text((150, 330), 'Vertical label', rotate=90)
            doc.save(other)
        self.source = other
        self.plan = Path(str(other)+'.pdftrans/plan.jsonl')
        rows = self.prepare()
        rows.append({'p': 1, 'type': 'RECT', 'rect': [130, 250, 200, 340], 'dst': 'Replacement'})
        self.save(rows)
        self.run_script('pdftrans.py', self.source, self.output)
        report = json.loads(Path(str(self.output)+'.report.json').read_text(encoding='utf-8'))
        self.assertTrue(any('旋转' in issue['message'] for issue in report['issues']))
        with pymupdf.open(self.output) as doc:
            self.assertIn('Vertical label', doc[0].get_text())


if __name__ == '__main__':
    unittest.main()
