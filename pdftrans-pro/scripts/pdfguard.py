"""Local PDF protections shared by the renderer and checker."""
from collections import Counter
import re
import unicodedata
import pymupdf


def link_target(link):
    kind = link['kind']
    if kind == pymupdf.LINK_NAMED:
        return kind, link.get('nameddest') or link.get('name'), link.get('page')
    point = link.get('to')
    if isinstance(point, pymupdf.Point):
        point = tuple(round(x, 2) for x in point)
    return kind, link.get('uri'), link.get('file'), link.get('page'), point


def link_key(link):
    return link_target(link), tuple(round(x, 2) for x in link['from'])


def erase_box(row, rect, blocks):
    """Redaction erases even barely touched glyphs. Trim edges next to retained text."""
    box = pymupdf.Rect(rect)
    for b, block in enumerate(blocks):
        if row['type'] == 'PARA' and b == row['b'] or b in row.get('blocks', ()):
            continue
        if not rect.intersects(block['rect']):
            continue
        for s, span in enumerate(block['spans']):
            if not span['text'].strip() or not rect.intersects(span['bbox']):
                continue
            if row['type'] == 'SPAN' and (b, s) == (row['b'], row['s']):
                continue
            if 'spans' in row and row['b'] == b and row['spans'][0] <= s <= row['spans'][1]:
                continue
            left, top, right, bottom = span['bbox']
            x, y = (left+right)/2, (top+bottom)/2
            if y >= rect.y1:
                box.y1 = min(box.y1, top - .02)
            elif y <= rect.y0:
                box.y0 = max(box.y0, bottom + .02)
            elif x >= rect.x1:
                box.x1 = min(box.x1, left - .02)
            elif x <= rect.x0:
                box.x0 = max(box.x0, right + .02)
            elif row['type'] != 'RECT' or 'spans' in row or ('b' in row and row['b'] != b):
                raise ValueError('会擦除相邻文字，请缩小区域或拆分处理')
    if box.is_empty or box.get_area() < .6 * rect.get_area():
        raise ValueError('与相邻文字重叠，无法安全擦除')
    return box


class PageText:
    """Extract once. Filter lines first, then take only glyphs centered in the box."""
    def __init__(self, page):
        data = page.get_text('rawdict', flags=pymupdf.TEXTFLAGS_RAWDICT & ~pymupdf.TEXT_PRESERVE_IMAGES)
        self.lines = []
        for block in data['blocks']:
            for line in block.get('lines', []):
                chars = []
                for span in line['spans']:
                    for ch in span['chars']:
                        x0, y0, x1, y1 = ch['bbox']
                        chars.append(((x0+x1)/2, (y0+y1)/2, ch['c'], ch['bbox']))
                self.lines.append((line['bbox'], chars))

    def within(self, rect):
        left, top, right, bottom = rect
        return '\n'.join(''.join(c for x, y, c, _ in chars if left <= x <= right and top <= y <= bottom)
                         for (x0, y0, x1, y1), chars in self.lines
                         if x0 <= right and x1 >= left and y0 <= bottom and y1 >= top).strip()

    def glyphs(self, rect):
        return [(c, box) for _, line in self.lines for x, y, c, box in line
                if rect.x0 <= x <= rect.x1 and rect.y0 <= y <= rect.y1 and not c.isspace()]


def link_labels(page):
    links = page.get_links()
    if not links:
        return []
    text = PageText(page)
    return [(link, text.within(link['from'])) for link in links]


def anchors(label, link, glyphs):
    """Match only within the translated passage, including individual citation numbers."""
    text = ''.join(c for c, _ in glyphs)
    name = link.get('nameddest') or ''
    label = ''.join(label.split())
    if label.isdigit():
        if name.startswith('Hfootnote.'):
            marker = label.translate(str.maketrans('0123456789', '⁰¹²³⁴⁵⁶⁷⁸⁹'))
            return [m.span() for m in re.finditer(marker, text)]
        if name.startswith('equation.'):
            return [m.span(1) for m in re.finditer('[（(](' + label + ')[）)]', text)]
        if name.startswith('cite.'):
            # Do not confuse e.g. [2] with 12, or a metric value in the prose.
            hits = [m.span() for group in re.finditer(r'\[[\d,;–—-]+\]', text)
                    for m in re.compile(r'(?<!\d)' + label + r'(?!\d)').finditer(text, *group.span())]
            single = [(a,b) for a,b in hits if text[a-1:b+1] == '['+label+']']
            return single or hits
        prefix = {'figure': r'(?:图|Fig\.?|Figure)', 'table': r'(?:表|Table)'}.get(name.partition('.')[0])
        if prefix:
            return [m.span(1) for m in re.finditer(prefix + '(' + label + r')(?!\d)', text, re.I)]
        return []
    candidates = [] if label == 'etal.' else [label]
    if link.get('uri'):
        candidates.append(link['uri'].split('://')[-1].rstrip('/'))
    # Hyperref often spans whitespace, or divides one link at a line break.
    if name.startswith('glo:'):
        abbr = name[4:].removesuffix('s')
        if re.fullmatch('[A-Za-z][A-Za-z0-9-]+', abbr):
            marks = [m.span(1) for m in re.finditer('[（(](' + re.escape(abbr) + 's?)[）)]', text)]
            if marks:
                return marks
    for candidate in candidates:
        if not candidate or len(candidate) < 2 or '\n' in candidate:
            continue
        hits = [m.span() for m in re.finditer(re.escape(candidate), text)]
        if hits:
            return hits
    return []


def match_citations(pending, runs):
    """Bind wrapped author fragments and year together, e.g. Yu / et al. / 2022c."""
    year = re.compile(r'(?:19|20)\d\d[a-z]?')
    for end, (n, label, link, _) in enumerate(pending):
        if n is None or not (link.get('nameddest') or '').startswith('cite.') or not year.fullmatch(label):
            continue
        start = end
        while start:
            prev, author, other, _ = pending[start-1]
            if prev != n or link_target(link) != link_target(other) or year.fullmatch(author):
                break
            start -= 1
        if start == end:
            continue
        names = [''.join(t.split()) for _, t, _, _ in pending[start:end]]
        if not all(names):
            continue
        pattern = ''.join('(' + re.escape(t) + ')' for t in names)
        pattern += r'[,，\[(（]*(' + re.escape(label) + r')(?![0-9a-z])'
        text = ''.join(c for c, _ in runs[n])
        hits = list(re.finditer(pattern, text))
        if hits:
            for i in range(start, end+1):
                pending[i][3][:] = [m.span(i-start+1) for m in hits]


def restore_links(page, labels, regions):
    if not labels:
        return [], []
    existing = Counter(link_key(link) for link in page.get_links())
    text = PageText(page)
    restored, lost, runs = [], [], {}
    pending = []
    for link, label in labels:
        key = link_key(link)
        if existing[key]:
            existing[key] -= 1
            continue
        center = (link['from'].tl + link['from'].br) / 2
        owners = [(n, target) for n, rect, target in regions if rect.contains(center)]
        n, box = owners[0] if len(owners) == 1 else (None, None)
        if box is not None and n not in runs:
            runs[n] = text.glyphs(box)
        hits = anchors(label, link, runs[n]) if box is not None else []
        pending.append((n, label, link, hits))
    match_citations(pending, runs)
    counts = Counter((n, label, link_target(link), tuple(hits)) for n, label, link, hits in pending)
    seen = Counter()
    placed = {}
    for n, label, link, hits in pending:
        key = n, label, link_target(link), tuple(hits)
        match = None
        if hits and len(hits) == counts[key]:
            a, b = hits[seen[key]]
            seen[key] += 1
            match = pymupdf.Rect(runs[n][a][1])
            for _, bbox in runs[n][a+1:b]:
                # A single rectangle spanning two lines would cover unrelated text.
                if abs(bbox[1] - match.y0) > .6 * match.height:
                    break
                match |= pymupdf.Rect(bbox)
        item = {'p': page.number+1, 'entry': n, 'label': label[:60]}
        target = dict(link)
        if target.get('nameddest'):
            target.update(kind=pymupdf.LINK_GOTO, page=-1, to=target['nameddest'])
        if match and placed.get(tuple(match)) == link_target(link):
            # Two wrapped pieces of one link can become one clickable label.
            restored.append(dict(item, rect=list(match), merged=True))
        elif (match and target['kind'] in (pymupdf.LINK_GOTO, pymupdf.LINK_URI)
                and not any(match.intersects(r) for r in placed)):
            target['from'] = match
            page.insert_link(target)
            placed[tuple(match)] = link_target(link)
            restored.append(dict(item, rect=list(match)))
        else:
            lost.append(item)
    return restored, lost


def formula_risk(block):
    if '\u0338' in block['text']:
        return '组合斜杠，核对不等号'
    for line in block['lines']:
        spans = [s for s in line['spans'] if s['text'].strip()]
        if len(spans) < 2:
            continue
        base = max(spans, key=lambda s: s['size'])
        if any(s['size'] < base['size'] * .85
               and abs(s['origin'][1] - base['origin'][1]) > base['size'] * .1
               and re.search(r'[A-Za-z0-9α-ω]', s['text']) for s in spans):
            return '上下标，核对公式或单位'


def check_symbols(source, translation):
    """Flag changes for contextual review. Never replace numbers by guessing."""
    def tokens(value):
        value = unicodedata.normalize('NFKC', value).replace('−', '-')
        return Counter(re.findall(r'(?<![A-Za-z0-9])[-+]?\d+(?:\.\d+)?%?|[≠≤≥±<>]', value))
    old, new = tokens(source), tokens(translation)
    if old != new:
        return {'missing': list((old-new).elements())[:6], 'added': list((new-old).elements())[:6]}
