#!/usr/bin/env python3
"""Check the delivered PDF, together with the exact plan and build that produced it."""
# source-mark: 70616c656c756e6172:68617368656e67
import argparse
from collections import Counter, defaultdict
import hashlib
import json
from pathlib import Path
import sys
from pdftrans import (active, blocks, coverage, fingerprint, load_plan, locate, norm,
                      plan_path, pymupdf, select_pages, state)
from pdfguard import link_target, PageText


def images(page):
    return Counter((image['digest'].hex(), tuple(round(v, 3) for v in image['transform']))
                   for image in page.get_image_info(hashes=True))


def check_page(before, after, entries, positions, failed, plan_checked, restored, complete):
    p = before.number + 1
    issues = []
    if (before.rect, before.cropbox, before.rotation) != (after.rect, after.cropbox, after.rotation):
        issues.append({'p': p, 'message': '页面尺寸/裁剪/旋转变化'})
    if images(before) != images(after):
        issues.append({'p': p, 'message': '图片对象内容或位置变化'})
    original = Counter(map(link_target, before.get_links()))
    links = after.get_links()
    current = Counter(map(link_target, links))
    for r in restored:
        if r['p'] == p and r.get('merged'):
            hits = [l for l in links if max(abs(a-b) for a,b in zip(l['from'], r['rect'])) < .02]
            if len(hits) == 1:
                original[link_target(hits[0])] -= 1
    if original != current:
        issues.append({'p': p, 'message': '链接目标或数量变化',
                       'lost': sum((original-current).values()), 'added': sum((current-original).values())})
    if not plan_checked:
        return issues
    extracted, replaced = blocks(before), []
    if complete:
        known = {b for _, r in entries for b in r.get('blocks', [r.get('b')])}
        missing = [b for b, block in enumerate(extracted) if b not in known and block['text'].strip()]
        if missing:
            issues.append({'p': p, 'message': '计划未覆盖原文块', 'blocks': missing[:20]})
    # A cached TextPage with get_text(clip=...) would ignore clip. Extract each box explicitly.
    text = PageText(after)
    for n, row in entries:
        if not active(row) or n in failed:
            continue
        try:
            rect, _, _ = locate(before, row, extracted)
            position = pymupdf.Rect(positions.get(str(n), rect))
            actual = norm(text.within(position + (-1, -2, 1, 2)))
            if norm(row['dst']) not in actual:
                issues.append({'p': p, 'entry': n, 'b': row.get('b'),
                               'message': '未找到完整译文: ' + row['dst'][:60]})
            else:
                replaced.append(rect)
        except (ValueError, KeyError, TypeError) as exc:
            issues.append({'p': p, 'entry': n, 'message': str(exc)})
    missing = []
    for b, block in enumerate(extracted):
        for sp in block['spans']:
            value = norm(sp['text'])
            if not value:
                continue
            rect = pymupdf.Rect(sp['bbox'])
            x, y = (rect.tl + rect.br) / 2
            if any(a.x0 <= x <= a.x1 and a.y0 <= y <= a.y1 for a in replaced):
                continue
            if value not in norm(text.within(rect + (-1, -2, 1, 2))):
                missing.append({'b': b, 'src': sp['text'][:60]})
    if missing:
        issues.append({'p': p, 'message': '缺少 %d 处保留文本/公式' % len(missing), 'examples': missing[:5]})
    return issues


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source')
    parser.add_argument('output')
    parser.add_argument('--plan-file')
    parser.add_argument('--pages')
    parser.add_argument('--complete', action='store_true', help='要求指定范围无待填、回退或缺失的计划')
    args = parser.parse_args()
    path = plan_path(args.source, args.plan_file)
    data = path.read_bytes() if path.exists() else None
    rows = load_plan(path, args.source, data) if data is not None else []
    report_path = Path(args.output + '.report.json')
    report = json.loads(report_path.read_text(encoding='utf-8')) if report_path.exists() else {}
    issues = []
    versions = {'source_sha256': fingerprint(args.source), 'output_sha256': fingerprint(args.output),
                'plan_sha256': hashlib.sha256(data).hexdigest() if data is not None else None}
    stale = [k for k, v in versions.items() if report.get(k) and report[k] != v]
    if stale:
        issues.append({'message': '报告版本不匹配，请重建译本', 'fields': stale})
    trusted = not stale and all(report.get(k) == v for k, v in versions.items())
    positions = report.get('translation_rects', {}) if trusted else {}
    with pymupdf.open(args.source) as source, pymupdf.open(args.output) as output:
        if len(source) != len(output):
            issues.append({'message': '页数不一致: %d -> %d' % (len(source), len(output))})
        pages = select_pages(args.pages, min(len(source), len(output)))
        if not pages:
            raise ValueError('没有可以比较的页面')
        groups = defaultdict(list)
        failed = set()
        if not stale:
            for item in report.get('issues', []):
                if item.get('p') is None or item['p'] in pages:
                    issues.append(item)
                    failed.add(item.get('entry'))
        for n, row in enumerate(rows, 1):
            p = row['p']
            if type(p) is not int or not 1 <= p <= len(source):
                if n not in failed:
                    issues.append({'entry': n, 'message': '页码无效'})
            elif p in pages:
                groups[p].append((n, row))
                if state(row) == 'fallback':
                    issues.append({'entry': n, 'p': p, 'message': '回退保留原文: ' + row['reason']})
        counts = coverage([row for group in groups.values() for _, row in group])
        if args.complete:
            if not rows or not trusted:
                issues.append({'message': '缺少计划或匹配的构建报告，不能确认完整性'})
            if counts['pending']:
                issues.append({'message': '仍有 %d 条未处理，请用 --batch 读取' % counts['pending']})
        for p in sorted(pages):
            before = source[p-1]
            restored = report.get('links', {}).get('restored', []) if trusted else []
            issues.extend(check_page(before, output[p-1], groups[p], positions, failed, bool(rows), restored,
                                     args.complete))
    status = ('ISSUES' if issues else 'STRUCTURE_ONLY' if not rows else
              'PARTIAL' if counts['pending'] or not trusted else 'CHECKED')
    key = 'partial_verification' if args.pages else 'verification'
    notices = sum(w.get('p') is None or w['p'] in pages for w in report.get('warnings', [])) if trusted else 0
    report[key] = {'pages': sorted(pages), 'issues': issues, 'plan_checked': bool(rows),
                   'build_warnings': notices, 'complete_required': args.complete,
                   'status': status, 'coverage': counts, 'versions': versions}
    report_path.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf-8')
    for item in issues[:10]:
        print('WARN p%s #%s: %s' % (item.get('p', '-'), item.get('entry', '-'), item['message']))
    print('%s: %d 页，%d 项验证问题，%d 项构建提示，待处理 %d；报告 %s' % (
        status, len(pages), len(issues), notices, counts['pending'], report_path))
    print('仅核对所选范围内的结构与文本，语义由模型核对。')
    return 1 if issues else 0


if __name__ == '__main__':
    try:
        sys.exit(main())
    except (ValueError, OSError, RuntimeError) as exc:
        sys.exit('ERROR: ' + str(exc))
