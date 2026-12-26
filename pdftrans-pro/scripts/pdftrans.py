#!/usr/bin/env python3
"""PDF translation: create one JSONL plan, fill dst, then rebuild.

  python pdftrans.py paper.pdf --plan
  python pdftrans.py paper.pdf translated.pdf
"""
import argparse
from contextlib import contextmanager
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import unicodedata

for stream in (sys.stdout, sys.stderr):
    if hasattr(stream, 'reconfigure'):
        stream.reconfigure(encoding='utf-8')

try:
    import pymupdf
except ImportError:
    sys.exit('缺少 PyMuPDF。请用已安装它的 Python，或运行: "%s" -m pip install pymupdf' % sys.executable)

from pdfguard import check_symbols, erase_box, formula_risk, link_labels, restore_links

# palelunar / hasheng


def norm(text):
    for old, new in {'ﬀ': 'ff', 'ﬁ': 'fi', 'ﬂ': 'fl', 'ﬃ': 'ffi', 'ﬄ': 'ffl'}.items():
        text = text.replace(old, new)
    return re.sub(r'\s+', '', text)


def fingerprint(path):
    digest = hashlib.sha256()
    with open(path, 'rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def blocks(page):
    result = []
    for block in page.get_text('dict', flags=pymupdf.TEXTFLAGS_DICT & ~pymupdf.TEXT_PRESERVE_IMAGES)['blocks']:
        if block['type'] != 0:
            continue
        spans = [sp for line in block['lines'] for sp in line['spans']]
        if spans:
            result.append({'rect': block['bbox'], 'size': max(sp['size'] for sp in spans),
                           'text': '\n'.join(''.join(sp['text'] for sp in line['spans'])
                                            for line in block['lines']), 'spans': spans,
                           'lines': block['lines']})
    return result


def plan_path(source, supplied=None):
    return Path(supplied) if supplied else Path(str(Path(source).resolve()) + '.pdftrans') / 'plan.jsonl'


def load_plan(path, source, data=None):
    rows, seen = [], set()
    data = Path(path).read_bytes() if data is None else data
    for line, text in enumerate(data.decode('utf-8-sig').splitlines(), 1):
        if not text.strip():
            continue
        try:
            row = json.loads(text)
            if row.get('meta'):
                if row.get('source_sha256') and row['source_sha256'] != fingerprint(source):
                    raise ValueError('计划属于另一份 PDF；请使用该文件对应的计划')
                continue
            kind = row.get('type', 'SPAN' if 's' in row else 'PARA')
            if kind not in ('PARA', 'SPAN', 'RECT') or not isinstance(row.get('dst', ''), str):
                raise ValueError('检查 type 和 dst 字段')
            if row.get('status') == 'fallback' and not (isinstance(row.get('reason'), str) and row['reason'].strip()):
                raise ValueError('回退需说明 reason')
            key = (row['p'], kind, row.get('b'), row.get('s'), tuple(row.get('rect', [])))
            if key in seen:
                raise ValueError('同一条目重复，请只保留一份')
            seen.add(key)
            rows.append(dict(row, type=kind))
        except (ValueError, KeyError, TypeError, AttributeError) as exc:
            raise ValueError('%s:%d: %s' % (path, line, exc)) from exc
    return rows


def create_plan(source, doc, path):
    if path.exists():
        rows = load_plan(path, source)
        print('已有计划，保留 %d 条内容: %s' % (len(rows), path))
        return
    extracted = [blocks(page) for page in doc]
    sizes = sorted(b['size'] for page in extracted for b in page)
    if not sizes:
        raise ValueError('未提取到文本；扫描件请先 OCR')
    body = sizes[len(sizes) // 2]
    rows = [{'meta': 1, 'source_sha256': fingerprint(source)}]
    for p, page in enumerate(extracted, 1):
        for b, block in enumerate(page):
            row = {'p': p, 'b': b, 'type': 'PARA', 'src': block['text'], 'dst': ''}
            if block['size'] >= body * 1.2 and len(block['text']) < 120:
                row['style'] = 'title' if p == 1 and block['size'] >= body * 1.5 else 'heading'
            rows.append(row)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open('x', encoding='utf-8') as stream:
        stream.write(''.join(json.dumps(row, ensure_ascii=False) + '\n' for row in rows))
    print('已生成 %d 条整块原文: %s' % (len(rows) - 1, path))


def state(row):
    if row.get('status') in ('skip', 'fallback'):
        return row['status']
    return 'filled' if row.get('dst', '').strip() else 'pending'


def active(row):
    return state(row) == 'filled'


def coverage(rows):
    return {key: sum(state(r) == key for r in rows)
            for key in ('pending', 'filled', 'skip', 'fallback')}


def select_pages(spec, count, start=1):
    if spec is None or spec == 'all':
        return set(range(start, start + count))
    selected = set()
    for part in spec.split(','):
        if not re.fullmatch(r'\s*\d+(?:\s*-\s*\d+)?\s*', part):
            raise ValueError('范围格式应为 3-5,7')
        ends = [int(x) for x in part.split('-')]
        if not start <= ends[0] <= ends[-1] < start + count:
            raise ValueError('范围不能倒序或超出边界')
        selected.update(range(ends[0], ends[-1] + 1))
    return selected


@contextmanager
def plan_lock(path):
    """Serialize plan commits using the existing backup. OS releases locks on exit."""
    with open(str(path) + '.bak', 'a+b') as backup:
        backup.seek(0)
        if os.name == 'nt':
            import msvcrt
            msvcrt.locking(backup.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(backup, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield backup


def save_plan(path, source, rows, original):
    fd, temporary = tempfile.mkstemp(dir=path.parent, suffix='.jsonl')
    try:
        with os.fdopen(fd, 'w', encoding='utf-8') as stream:
            for row in [{'meta': 1, 'source_sha256': fingerprint(source)}] + rows:
                stream.write(json.dumps(row, ensure_ascii=False) + '\n')
        with plan_lock(path) as backup:
            if path.read_bytes() != original:
                raise ValueError('计划已变化，请重新读取')
            backup.truncate(0)
            backup.write(original)
            backup.flush()
            os.replace(temporary, path)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)


def batch_key(source, data, ids):
    # Compact ranges identify the writable entries, never the surrounding context.
    ranges = []
    for n in ids:
        if ranges and ranges[-1][1] + 1 == n:
            ranges[-1][1] = n
        else:
            ranges.append([n, n])
    spec = ','.join(str(a) if a == b else f'{a}-{b}' for a, b in ranges)
    h = hashlib.sha256(data)
    h.update((fingerprint(source) + ':' + spec).encode())
    return h.hexdigest()[:20] + ':' + spec


def read_batch(source, doc, path, args):
    data = path.read_bytes()
    rows = load_plan(path, source, data)
    pages = select_pages(args.pages, len(doc))
    ids = select_pages(args.entries, len(rows)) if args.entries else None
    src, previous, used = {}, {}, 0
    for n, row in enumerate(rows, 1):
        if type(row['p']) is not int or not 1 <= row['p'] <= len(doc):
            raise ValueError(f'编号 {n} 页码无效，请检查计划')
        if row['p'] not in pages or (n not in ids if ids is not None else state(row) != 'pending'):
            continue
        text = row.get('src', '')
        if row['type'] == 'SPAN' or not text:
            page = doc[row['p'] - 1]
            rect, _, _ = locate(page, row, blocks(page))
            text = page.get_textbox(rect)
        if src and used + len(text) + 8 > args.limit:
            break
        src[n] = text
        used += len(text) + 8
        if row.get('dst'):
            previous[n] = row['dst']
    result = {'batch': batch_key(source, data, src), 'src': src}
    if ids is not None:
        result['location'] = {n: [rows[n-1]['p'], rows[n-1].get('b')] for n in src}
    if previous:
        result['dst'] = previous
    if src:
        # Short read-only hints at batch boundaries. Never join physical regions.
        first, last = min(src), max(src)
        if first > 1 and not re.search(r'[。.!?！？]$', rows[first-2].get('src', '').rstrip()):
            result['before'] = rows[first-2].get('src', '')[-160:]
        if last < len(rows) and not re.search(r'[。.!?！？]$', src[last].rstrip()):
            result['after'] = rows[last].get('src', '')[:160]
    print(json.dumps(result, ensure_ascii=False, separators=(',', ':')))


def unique_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError('重复的 JSON 键')
    return obj


def translate_parts(doc, row, parts):
    """Translate selected inline runs; the remaining glyphs keep their original positions."""
    if row['type'] != 'PARA' or not isinstance(parts, list) or not parts:
        raise ValueError('parts 需要一个原始 PARA 和非空片段数组')
    page = doc[row['p'] - 1]
    extracted = blocks(page)
    locate(page, row, extracted)
    block = extracted[row['b']]
    line_ids = [i for i, line in enumerate(block['lines']) for _ in line['spans']]
    previous = -1
    result = []
    for part in parts:
        if not isinstance(part, list) or len(part) != 3:
            raise ValueError('片段格式为 [首span,末span,译文]')
        start, end, dst = part
        if (type(start) is not int or type(end) is not int or not previous < start <= end < len(line_ids)
                or not isinstance(dst, str) or not dst.strip()):
            raise ValueError('片段应为有序、不重叠的 span 范围和非空译文')
        if line_ids[start] != line_ids[end]:
            if ((start == 0 and end == len(line_ids)-1)
                    or (start and line_ids[start-1] == line_ids[start])
                    or (end+1 < len(line_ids) and line_ids[end+1] == line_ids[end])):
                raise ValueError('跨行片段须完整选择各行，整段翻译请用 dst')
        spans = block['spans'][start:end+1]
        visible = [sp for sp in spans if sp['text'].strip()]
        if not visible:
            raise ValueError('片段只有空白字符')
        rect = pymupdf.Rect(visible[0]['bbox'])
        for sp in visible[1:]:
            rect |= pymupdf.Rect(sp['bbox'])
        if any(rect.intersects(other['rect']) for other in result):
            raise ValueError('片段覆盖区域重叠')
        result.append({'p': row['p'], 'b': row['b'], 'type': 'RECT', 'rect': list(rect),
                       'size': max(sp['size'] for sp in visible), 'spans': [start, end],
                       'src': ''.join(('\n' if i > start and line_ids[i-1] != line_ids[i] else '') + sp['text']
                                      for i, sp in enumerate(spans, start)), 'dst': dst})
        previous = end
    return result


def apply_batch(source, doc, path, supplied):
    payload = sys.stdin.buffer.read() if supplied == '-' else Path(supplied).read_bytes()
    patch = json.loads(payload.decode('utf-8-sig'), object_pairs_hook=unique_object)
    if not isinstance(patch, dict) or patch.keys() - {'batch', 'dst', 'keep', 'fallback', 'parts'}:
        raise ValueError('仅接受 batch、dst、keep、fallback、parts')
    data = path.read_bytes()
    rows = load_plan(path, source, data)
    token = patch.get('batch')
    if not isinstance(token, str) or ':' not in token:
        raise ValueError('请提供 --batch 返回的 batch')
    allowed = select_pages(token.partition(':')[2], len(rows))
    if token != batch_key(source, data, sorted(allowed)):
        raise ValueError('批次已过期或范围不符，请重新读取')
    changed = set()
    split = {}
    for key in ('dst', 'keep', 'fallback', 'parts'):
        values = patch.get(key, [] if key == 'keep' else {})
        if key == 'keep' and isinstance(values, str) and values != 'all':
            values = sorted(select_pages(values, len(rows)))
        if not isinstance(values, list if key == 'keep' else dict):
            raise ValueError('dst、parts 和 fallback 为对象，keep 为编号数组或范围')
        for raw in values:
            if not re.fullmatch('[1-9][0-9]*', str(raw)):
                raise ValueError('编号应为正整数')
            n = int(raw)
            if n not in allowed or n in changed:
                raise ValueError(f'编号 {n} 越界或重复')
            changed.add(n)
            row = rows[n-1]
            if key == 'parts':
                split[n] = translate_parts(doc, row, values[raw])
                continue
            if key != 'keep' and (not isinstance(values[raw], str) or not values[raw].strip()):
                raise ValueError(f'编号 {n} 缺少译文或回退原因')
            row.pop('reason', None)
            if key == 'dst':
                row.pop('status', None)
                row['dst'] = values[raw]
            elif key == 'keep':
                row['status'] = 'skip'
            else:
                row.update(status='fallback', reason=values[raw])
    if not changed:
        raise ValueError('未提交任何条目')
    for n in sorted(split, reverse=True):
        rows[n-1:n] = split[n]
    save_plan(path, source, rows, data)
    print(json.dumps({'updated': len(changed), **coverage(rows)}))


def edit_region(source, doc, path, page_number, block_spec, cells=False):
    if not 1 <= page_number <= len(doc):
        raise ValueError('页码超出范围')
    original = path.read_bytes()
    page, rows = doc[page_number - 1], load_plan(path, source, original)
    extracted = blocks(page)
    selected = select_pages(block_spec, len(extracted), start=0)
    if cells and len(selected) != 1:
        raise ValueError('--cells 一次指定一个表格块')
    def belongs(row):
        ids = set(row.get('blocks', [row['b']] if 'b' in row else []))
        if row.get('p') != page_number or not ids & selected:
            return False
        if not ids <= selected:
            raise ValueError('已有合并条目跨越选择范围，请完整选择其 blocks')
        return True
    chosen = [r for r in rows if belongs(r)]
    if any(r['type'] != 'PARA' or state(r) in ('skip', 'fallback') for r in chosen):
        raise ValueError('选择包含已拆分、合并或保留的条目，请按编号分别处理')
    if {r['b'] for r in chosen} != selected or len(chosen) != len(selected):
        raise ValueError('计划缺少所选原文或条目重复')
    if len({active(r) for r in chosen}) > 1:
        raise ValueError('不能合并部分已译的块；请连读后分别回填')
    chosen.sort(key=lambda r: r['b'])
    replacements = []
    if cells:
        if any(active(r) for r in chosen):
            raise ValueError('该块已有译文，不能自动拆分译文；请先备份并清空该块 dst')
        b = next(iter(selected))
        for line in extracted[b]['lines']:
            groups = []
            for sp in sorted(line['spans'], key=lambda s: s['bbox'][0]):
                if not groups or sp['bbox'][0] - groups[-1][-1]['bbox'][2] > 1.5 * max(sp['size'], groups[-1][-1]['size']):
                    groups.append([])
                groups[-1].append(sp)
            for group in groups:
                rect = pymupdf.Rect(group[0]['bbox'])
                for sp in group[1:]:
                    rect |= pymupdf.Rect(sp['bbox'])
                text = ' '.join(sp['text'].strip() for sp in group).strip()
                if text:
                    replacements.append({'p': page_number, 'b': b, 'type': 'RECT', 'rect': list(rect),
                                         'size': max(sp['size'] for sp in group), 'src': text, 'dst': ''})
        if not replacements:
            raise ValueError('未找到候选单元格，保留原条目')
    else:
        rect = pymupdf.Rect(extracted[min(selected)]['rect'])
        for b in selected:
            rect |= pymupdf.Rect(extracted[b]['rect'])
        other = [b for b, block in enumerate(extracted) if b not in selected and
                 (rect & pymupdf.Rect(block['rect'])).get_area() > 0.25 * pymupdf.Rect(block['rect']).get_area()]
        if other:
            raise ValueError('并集还会覆盖未选择的块 %s，请核对同栏区域后明确选择' % other)
        replacements = [{'p': page_number, 'blocks': sorted(selected), 'type': 'RECT', 'rect': list(rect),
                         'src': '\n'.join(extracted[b]['text'] for b in sorted(selected)),
                         'dst': '\n'.join(r['dst'] for r in chosen if active(r))}]
        if all(r.get('style') in ('heading', 'title', 'headc') for r in chosen):
            replacements[0]['style'] = 'title' if page_number == 1 and min(selected) == 0 else 'heading'
    remaining = [r for r in rows if not belongs(r)]
    insertion = next(i for i, r in enumerate(rows) if belongs(r))
    remaining[insertion:insertion] = replacements
    save_plan(path, source, remaining, original)
    print('已用 %d 条替换 %d 条；请核对 src/dst 和区域。备份: %s.bak' % (len(replacements), len(chosen), path))


def locate(page, row, extracted):
    """Return the original rectangle, font size and baseline for a translation."""
    kind = row['type']
    if kind == 'RECT':
        rect = pymupdf.Rect(row['rect'])
        nearby = [sp for b in extracted for sp in b['spans']
                  if (rect & pymupdf.Rect(sp['bbox'])).get_area() > 1]
        size = float(row.get('size', max((sp['size'] for sp in nearby), default=10)))
        origin = (rect.x0, nearby[0]['origin'][1] if nearby else rect.y1 - size * 0.2)
    else:
        index = row['b']
        if type(index) is not int or not 0 <= index < len(extracted):
            raise ValueError('块编号超出范围')
        block = extracted[index]
        if kind == 'SPAN':
            index = row['s']
            if type(index) is not int or not 0 <= index < len(block['spans']):
                raise ValueError('span 编号超出范围')
            sp = block['spans'][index]
            rect, size, origin, text = pymupdf.Rect(sp['bbox']), sp['size'], sp['origin'], sp['text']
        else:
            rect, size, origin, text = pymupdf.Rect(block['rect']), block['size'], block['spans'][0]['origin'], block['text']
        if row.get('src') and norm(row['src']) != norm(text):
            # A plan starts with block-level src; selecting one span still identifies that source.
            if kind != 'SPAN' or norm(row['src']) != norm(block['text']):
                raise ValueError('src 与所选原文不一致；请用 --show 核对，将 src 更新为所选文本')
        size = float(row.get('size', size))
    if rect.is_empty or rect.is_infinite or not page.rect.contains(rect) or not 0 < size <= 200:
        raise ValueError('区域或字号无效')
    return rect, size, origin


def wrap_lines(text, font, size, width, widths=None):
    """CJK character wrapping with punctuation attachment and intact Latin words/references."""
    widths = {} if widths is None else widths
    opening, closing = '（([【《「『“‘', '，。！？、：；,.!?;:）)]】》」』”’%％'
    lines = []
    for paragraph in text.split('\n'):
        units = []
        for token in re.findall(r'\[[0-9][0-9,;\s–—-]*\]|[A-Za-z0-9_]+(?:[./:@+–−-][A-Za-z0-9_]+)*|[^\S\n]+|.', paragraph):
            if units and (token[0] in closing or unicodedata.combining(token[0])):
                if units[-1].isspace():
                    units.pop()
                if units:
                    units[-1] += token
                    continue
            if units and units[-1][-1] in opening:
                if not token.isspace():
                    units[-1] += token
            else:
                units.append(token)
        line, used = '', 0.0
        for unit in units:
            if unit not in widths:
                widths[unit] = font.text_length(unit, fontsize=1)
            advance = widths[unit] * size
            if advance > width + 0.01 and not unit.isspace():
                raise ValueError('单词或引用超过行宽')
            if line and used + advance > width + 0.01:
                lines.append(line.rstrip())
                line, used = '', 0.0
            if not line and unit.isspace():
                continue
            line, used = line + unit, used + advance
        lines.append(line.rstrip())
    return lines


def fit(page, row, rect, size, origin, fonts, exact=False):
    heading = row.get('style', 'body') in ('heading', 'title', 'headc')
    path = os.environ.get('PDFTRANS_SIMHEI' if heading else 'PDFTRANS_SIMSUN',
                          r'C:\Windows\Fonts\simhei.ttf' if heading else r'C:\Windows\Fonts\simsun.ttc')
    if path not in fonts:
        fonts[path] = pymupdf.Font(fontfile=path)
    font, text = fonts[path], row['dst']
    align = row.get('align', 'center' if row.get('style') in ('title', 'headc', 'caption') else 'left')
    align = {'left': 0, 'center': 0.5, 'right': 1}[align]
    lineheight = float(row.get('lineheight', 1.1))
    if not 1 <= lineheight <= 2:
        raise ValueError('lineheight 应在 1 到 2 之间')
    one_line = row['type'] == 'SPAN' or (row['type'] == 'RECT' and rect.height < size * 1.6)
    widths = {}

    def attempt(candidate):
        writer = pymupdf.TextWriter(page.rect)
        try:
            if one_line:
                width = font.text_length(text, fontsize=candidate)
                if '\n' in text or width > rect.width + 0.5:
                    return None
                writer.append((rect.x0 + (rect.width - width) * align, origin[1]), text, font=font, fontsize=candidate)
                height = rect.height
            else:
                lines = wrap_lines(text, font, candidate, rect.width, widths)
                steps = len(lines) - 1
                font_height = font.ascender - font.descender
                height = (font_height + steps * lineheight) * candidate
                if height > rect.height + 0.01:
                    return None
                for number, line in enumerate(lines):
                    x = rect.x0 + (rect.width - font.text_length(line, fontsize=candidate)) * align
                    y = rect.y0 + (font.ascender + number * lineheight) * candidate
                    writer.append((x, y), line, font=font, fontsize=candidate)
            return writer, height
        except ValueError:
            return None

    writer = attempt(size)
    if writer is not None:
        return (*writer, size)
    if exact:
        return None
    low, high = size * 0.55, size
    writer = attempt(low)
    if writer is None:
        return None, 0, 0
    for _ in range(5):
        middle = (low + high) / 2
        candidate = attempt(middle)
        if candidate is None:
            high = middle
        else:
            low, writer = middle, candidate
    return (*writer, low)


@dataclass
class Placement:
    entry: int
    row: dict
    rect: pymupdf.Rect
    erase: pymupdf.Rect
    size: float
    writer: object
    height: float
    actual: float


def fit_column(page, group, fonts):
    """Spend only the group's original text height, preserving all inter-paragraph gaps."""
    low = min(item.actual for item in group)
    high = min(item.size for item in group)
    if low >= high - .01:
        return
    available = sum(item.rect.height for item in group)
    low = max(low, max(item.size for item in group) * .55 - .01)
    best = None
    for step in range(7):
        candidate = high if not step else (low + high) / 2
        trials = []
        for item in group:
            box = pymupdf.Rect(item.rect)
            box.y1 = box.y0 + available
            trial = fit(page, item.row, box, candidate, None, fonts, exact=True)
            if trial is None:
                break
            trials.append(trial)
        if len(trials) == len(group) and sum(t[1] for t in trials) <= available:
            low, best = candidate, trials
            if not step:
                break
        else:
            high = candidate
    if best:
        for item, trial in zip(group, best):
            item.writer, item.height, item.actual = trial


def paragraph_positions(page, extracted, ready, fonts):
    """Flow only consecutive body paragraphs in a clear single-column corridor."""
    if page.rotation:
        return {}
    original = [pymupdf.Rect(block['rect']) for block in extracted]
    body, anchors = {}, []
    for item in ready:
        row = item.row
        block = extracted[row['b']] if row['type'] == 'PARA' else None
        if (block and row.get('style', 'body') == 'body' and not {'align', 'lineheight', 'size'} & row.keys()
                and (len(block['lines']) > 1 or (item.rect.width >= 16 * item.size
                                                  and block['text'].rstrip().endswith('-')))
                and all(second['spans'][0]['origin'][1] - first['spans'][0]['origin'][1] > item.size * 0.5
                        for first, second in zip(block['lines'], block['lines'][1:]))
                and not re.match(r'\s*(?:fig(?:ure)?\.?|tab(?:le)?\.?|[图表])\s*\d', block['text'], re.I)):
            body[row['b']] = item
        else:
            anchors.append(item.rect)
    if len(body) < 2:
        return {}
    anchors += [pymupdf.Rect(i['bbox']) for i in page.get_image_info()]
    anchors += [pymupdf.Rect(d['rect']) + (-0.25, -0.25, 0.25, 0.25) for d in page.get_drawings()]
    anchors += [link['from'] for link in page.get_links()
                if not any(item.writer and item.erase.contains((link['from'].tl + link['from'].br) / 2)
                           for item in ready)]
    anchors += [a.rect for a in page.annots()]
    chains = {}
    for b in sorted(body, key=lambda b: (original[b].y0, original[b].x0)):
        rect, size = original[b], body[b].size
        previous = [a for a, old in enumerate(original) if old.y0 < rect.y0 and
                    min(old.x1, rect.x1) > max(old.x0, rect.x0)]
        a = max(previous, key=lambda a: original[a].y1, default=None)
        if a in chains:
            old = original[a]
            corridor = old | rect
            if (0 <= rect.y0 - old.y1 <= 3 * size
                    and abs(old.x0 - rect.x0) <= 2 * size and abs(old.x1 - rect.x1) <= size
                    and abs(body[a].size - size) <= .1 * size
                    and not any(corridor.intersects(anchor) for anchor in anchors)
                    and not any(corridor.intersects(other) for i, other in enumerate(original) if i not in (a,b))):
                chains[b] = chains.pop(a) + [body[b]]
                continue
        chains[b] = [body[b]]
    moved = {}
    for group in chains.values():
        if len(group) < 2:
            continue
        fit_column(page, group, fonts)
        offset = 0
        for item in group:
            if not item.writer:
                offset = 0
                continue
            rect = item.rect
            # Even the first paragraph must relinquish the space used by its successor.
            top = rect.y0 + offset
            moved[item.entry] = [rect.x0, top, rect.x1, top + item.height]
            offset += item.height - rect.height
    return moved


def rebuild(source, output, doc, rows, overlay=False, plan_hash=None):
    output = Path(output).resolve()
    if output == Path(source).resolve() or (output.exists() and os.path.samefile(source, output)):
        raise ValueError('输出不能覆盖原 PDF')
    groups, issues, warnings, fonts, written = {}, [], [], {}, 0
    restored, lost = [], []
    moved = {}
    for index, row in enumerate(rows, 1):
        if not active(row):
            continue
        p = row.get('p')
        if type(p) is not int or not 1 <= p <= len(doc):
            issues.append({'entry': index, 'message': '页码无效，本条未写入'})
        else:
            groups.setdefault(p, []).append((index, row))
    for p, items in groups.items():
        page, ready = doc[p - 1], []
        extracted = blocks(page)
        for index, row in items:
            try:
                rect, size, origin = locate(page, row, extracted)
                rotated = [line for b in extracted for line in b['lines']
                           if tuple(line['dir']) != (1, 0) and (rect & pymupdf.Rect(line['bbox'])).get_area() > 0]
                if rotated:
                    raise ValueError('区域包含旋转文字；请调整区域以保留图内标注')
                if '\u0338' in row['dst']:
                    raise ValueError('组合斜杠可能错位，请核对原图并使用正确关系符或保留原文')
                if any((rect & item.rect).get_area() > 0.25 * min(rect.get_area(), item.rect.get_area())
                       for item in ready):
                    raise ValueError('与另一条译文区域重复，请合并条目')
                erase = erase_box(row, rect, extracted)
                writer, height, actual_size = fit(page, row, rect, size, origin, fonts)
                ready.append(Placement(index, row, rect, erase, size, writer, height, actual_size))
                if row['type'] == 'PARA':
                    block = extracted[row['b']]
                    risk = formula_risk(block)
                    if risk:
                        warnings.append({'entry': index, 'p': p, 'b': row['b'], 'message': risk})
                    diff = check_symbols(block['text'], row['dst'])
                    if diff:
                        warnings.append({'entry': index, 'p': p, 'b': row['b'],
                                         'message': '数字或关系符变化，结合上下文核对', **diff})
            except (ValueError, KeyError, TypeError, RuntimeError, OSError) as exc:
                issues.append({'entry': index, 'p': p, 'b': row.get('b'), 'message': str(exc)})
        if not ready:
            continue
        positions = {} if overlay else paragraph_positions(page, extracted, ready, fonts)
        for item in ready:
            ref = {'entry': item.entry, 'p': p, 'b': item.row.get('b')}
            if not item.writer:
                issues.append(dict(ref, message='译文放不下；本条保留原文，请等义精简或调整区域'))
            elif item.actual < item.size * .9:
                warnings.append(dict(ref, message='字号缩小超过10%', size=round(item.actual, 2),
                                     original_size=round(item.size, 2)))
        ready = [item for item in ready if item.writer]
        if not ready:
            continue
        moved.update(positions)
        labels = [] if overlay else link_labels(page)
        if overlay:
            for item in ready:
                page.draw_rect(item.erase, color=None, fill=(1, 1, 1))
        else:
            for item in ready:
                page.add_redact_annot(item.erase, fill=False)
            page.apply_redactions(images=pymupdf.PDF_REDACT_IMAGE_NONE,
                                  graphics=pymupdf.PDF_REDACT_LINE_ART_NONE)
        for item in ready:
            index, rect, writer = item.entry, item.rect, item.writer
            matrix = pymupdf.Matrix(1, 0, 0, 1, 0, rect.y0 - positions[index][1]) if index in positions else None
            writer.write_text(page, color=(0, 0, 0), matrix=matrix)
        written += len(ready)
        if labels:
            page = doc.reload_page(page)
            regions = [(r.entry, r.rect, pymupdf.Rect(positions.get(r.entry, r.rect))) for r in ready]
            added, missing = restore_links(page, labels, regions)
            restored.extend(added)
            lost.extend(missing)
    output.parent.mkdir(parents=True, exist_ok=True)
    fd, temporary = tempfile.mkstemp(suffix='.pdf', dir=output.parent)
    os.close(fd)
    try:
        try:
            doc.subset_fonts()
        except (RuntimeError, ValueError) as exc:
            warnings.append({'message': '字体精简未完成，保留原字体: ' + str(exc)})
        doc.save(temporary, garbage=4, deflate=True)
        os.replace(temporary, output)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)
    report = {'written': written, 'retained': len(rows) - written,
              'source_sha256': fingerprint(source), 'plan_sha256': plan_hash,
              'output_sha256': fingerprint(output), 'coverage': coverage(rows),
              'links': {'restored': restored, 'lost': lost},
              'fallback': [{'entry': i, 'p': r['p'], 'message': r['reason']}
                           for i, r in enumerate(rows, 1) if state(r) == 'fallback'],
              'mode': 'overlay' if overlay else 'replace', 'issues': issues, 'warnings': warnings}
    if moved:
        report['translation_rects'] = moved
    Path(str(output) + '.report.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf-8')
    print('已写入 %d 条，保留原文 %d 条: %s' % (written, report['retained'], output))
    if issues:
        print('WARN: %d 条未能写入，见 %s.report.json' % (len(issues), output))
    if report['fallback']:
        print('WARN: %d 条回退保留原文' % len(report['fallback']))
    hints = {}
    for warning in warnings:
        hints.setdefault(warning['message'], []).append(str(warning.get('entry', '-')))
    for message, ids in hints.items():
        print('NOTE: %s [%s%s]' % (message, ','.join(ids[:15]), ',…' if len(ids) > 15 else ''))
    if lost:
        print('WARN: %d 个链接未唯一定位，见报告 links.lost' % len(lost))
    if overlay:
        print('NOTE: 白底覆盖模式保留底层原文；请目检背景、公式与图片。')


def preview_entries(source, doc, path, output, spec):
    if not output:
        raise ValueError('局部对照需要同时指定原文和译本')
    data = path.read_bytes()
    rows = load_plan(path, source, data)
    report = json.loads(Path(str(output) + '.report.json').read_text(encoding='utf-8'))
    if (report.get('plan_sha256') != hashlib.sha256(data).hexdigest()
            or report.get('output_sha256') != fingerprint(output)
            or report.get('source_sha256') != fingerprint(source)):
        raise ValueError('对照报告已过期，请重新生成译本')
    folder = Path(str(Path(output).resolve()) + '.preview')
    folder.mkdir(exist_ok=True)
    with pymupdf.open(output) as translated:
        for n in sorted(select_pages(spec, len(rows))):
            row = rows[n-1]
            p = row['p']
            if type(p) is not int or not 1 <= p <= len(doc):
                raise ValueError('页码无效')
            original, after = doc[p-1], translated[p-1]
            rect, _, _ = locate(original, row, blocks(original))
            target = pymupdf.Rect(report.get('translation_rects', {}).get(str(n), rect))
            for label, page, box in [('src', original, rect), ('dst', after, target)]:
                dest = folder / f'p{p:03d}-{n}-{label}.png'
                page.get_pixmap(dpi=216, clip=(box + (-8, -8, 8, 8)) * page.rotation_matrix).save(str(dest))
                print(dest)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source')
    parser.add_argument('output', nargs='?')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--plan', action='store_true')
    mode.add_argument('--batch', action='store_true', help='按短编号读取待填原文，返回批次凭据')
    mode.add_argument('--apply', metavar='FILE', help='回填 JSON，- 从标准输入读取')
    mode.add_argument('--show', nargs=2, type=int, metavar=('PAGE', 'BLOCK'))
    mode.add_argument('--list', action='store_true', help='紧凑的计划概览，不输出全文')
    mode.add_argument('--preview', nargs='?', const='all', metavar='PAGES', help='渲染输入 PDF 的页码，例如 1,3-5')
    mode.add_argument('--merge', nargs=2, metavar=('PAGE', 'BLOCKS'), help='明确选择同页块合并为 RECT，例如 4 6-8')
    mode.add_argument('--cells', nargs=2, metavar=('PAGE', 'BLOCK'), help='将未填写的表格块按视觉行与列间距拆为候选单元格')
    parser.add_argument('--pages', help='限制 --list 或 --batch 的页码')
    parser.add_argument('--entries', help='--batch 指定条目（含已译）或 --preview 局部对照，如 1,3-5')
    parser.add_argument('--limit', type=int, help='批次原文字符预算，至少返回一条，默认 6000')
    parser.add_argument('--pending', action='store_true', help='--list 只列待处理项，排除明确保留和回退')
    parser.add_argument('--plan-file', help='只读取指定的一个 JSONL；默认 <输入.pdf>.pdftrans/plan.jsonl')
    parser.add_argument('--overlay', action='store_true', help='白底覆盖文字，保留底层原文；用于局部删除损坏公式时')
    args = parser.parse_args()
    if args.pending and not args.list or args.pages and not (args.list or args.batch):
        parser.error('--pending 需配合 --list，--pages 需配合 --list 或 --batch')
    if args.entries is not None and (not args.entries or not (args.batch or args.preview)):
        parser.error('--entries 需配合 --batch 或 --preview 并指定编号')
    if args.limit is not None and (not args.batch or args.limit <= 0):
        parser.error('--limit 需配合 --batch 且为正数')
    path = plan_path(args.source, args.plan_file)
    with pymupdf.open(args.source) as doc:
        if args.plan:
            create_plan(args.source, doc, path)
        elif args.batch:
            args.limit = args.limit or 6000
            read_batch(args.source, doc, path, args)
        elif args.apply:
            apply_batch(args.source, doc, path, args.apply)
        elif args.list:
            rows = load_plan(path, args.source)
            selected = select_pages(args.pages, len(doc))
            shown = [(i,r) for i,r in enumerate(rows,1) if r['p'] in selected and (not args.pending or state(r) == 'pending')]
            print('共 %d 条，已填写 %d；本次显示 %d（未填写不等于漏译）' % (len(rows), sum(active(r) for r in rows), len(shown)))
            for n, row in shown:
                identity = 'b' + str(row['b']) if 'b' in row else 'blocks=' + str(row.get('blocks', 'rect'))
                if 's' in row:
                    identity += '/s' + str(row['s'])
                print('#%d p%d %s %s %s | %s' % (n, row['p'], identity, row['type'], state(row),
                                              re.sub(r'\s+', ' ', row.get('src', ''))[:70]))
        elif args.preview and args.entries:
            preview_entries(args.source, doc, path, args.output, args.entries)
        elif args.preview:
            folder = Path(str(Path(args.source).resolve()) + '.preview')
            folder.mkdir(exist_ok=True)
            for p in sorted(select_pages(args.preview, len(doc))):
                image_path = folder / ('p%03d.png' % p)
                doc[p - 1].get_pixmap(dpi=120).save(str(image_path))
                print(image_path)
        elif args.merge or args.cells:
            p, spec = args.merge or args.cells
            edit_region(args.source, doc, path, int(p), spec, cells=bool(args.cells))
        elif args.show:
            p, b = args.show
            extracted = blocks(doc[p - 1]) if 1 <= p <= len(doc) else []
            if not 0 <= b < len(extracted):
                raise ValueError('页码或块编号超出范围')
            block = extracted[b]
            print('p%d b%d rect=%s size=%.2f\n%s' % (p, b, tuple(round(v, 2) for v in block['rect']), block['size'], block['text']))
            for s, sp in enumerate(block['spans']):
                print('s%d rect=%s size=%.2f | %s' % (s, tuple(round(v, 2) for v in sp['bbox']), sp['size'], sp['text']))
        else:
            data = path.read_bytes()
            rows = load_plan(path, args.source, data)
            output = args.output or str(Path(args.source).with_name(Path(args.source).stem + '_translated.pdf'))
            if Path(output).resolve() == path.resolve():
                raise ValueError('输出不能覆盖计划')
            rebuild(args.source, output, doc, rows, args.overlay, hashlib.sha256(data).hexdigest())


if __name__ == '__main__':
    try:
        main()
    except (ValueError, OSError, RuntimeError) as exc:
        sys.exit('ERROR: ' + str(exc))
