"""Mutation fuzzer for rfc-tools' Markdown frontend, seeded from the Encove architecture draft.

fuzz.py [--seconds N] [--workers N] [--seed S]

Each iteration builds a smaller document from randomly chosen blocks of the seed, applies
structural, inline and header mutations, and compares rfc-tools against kramdown-rfc + xml2rfc
(see compare.py). Differences are minimized (block-, then line-level ddmin) and written to
found/<n>.md with the difference in found/<n>.txt.
"""
import hashlib
import multiprocessing
import os
import random
import re
import sys
import tempfile
import time

import compare

HERE = os.path.dirname(os.path.abspath(__file__))
SEED = open(os.path.join(compare.ROOT, 'tests', 'specs', 'encove-architecture.md'),
            encoding='utf-8').read()
FOUND = os.environ.get('FOUND_DIR', os.path.join(HERE, 'found'))
CACHED = sorted(f[len('reference.'):-len('.xml')] for f in os.listdir(compare.REFCACHE))
CACHED_ANCHORS = [c.replace('RFC.', 'RFC').replace('I-D.', 'I-D.') for c in CACHED]
CACHED_ANCHORS = ['RFC%d' % int(c[4:]) if c.startswith('RFC.') else c
                  for c in CACHED]


def split_seed():
    i = SEED.index('\n--- abstract')
    header = SEED[:i + 1]
    parts = re.split(r'^--- (abstract|middle|back)\n', SEED[i + 1:], flags=re.M)
    sections = dict(zip(parts[1::2], parts[2::2]))
    return header, {k: chunks(v) for k, v in sections.items()}


def chunks(text):
    """Blank-line separated blocks, with fenced code kept whole"""
    out, cur, fence = [], [], None
    for line in text.split('\n'):
        if fence:
            cur.append(line)
            if line.startswith(fence):
                fence = None
            continue
        m = re.match(r'^(~~~+|```+)', line)
        if m:
            fence = m.group(1)
            cur.append(line)
            continue
        if line.strip() == '':
            if cur:
                out.append('\n'.join(cur))
                cur = []
        else:
            cur.append(line)
    if cur:
        out.append('\n'.join(cur))
    return out


HEADER, PARTS = split_seed()
POOL = PARTS['middle'] + PARTS['back']
HEADINGS = [c for c in POOL if c.startswith('#')]
REF_ANCHORS = set(re.findall(r'^  ([\w.-]+):', HEADER, flags=re.M)) | set(CACHED_ANCHORS)

INLINE = [
    '`code`', '`a b`', '``x`y``', '*em*', '**strong**', '_em_', '__strong__', '***both***',
    '{{RFC2119}}', '{{!RFC8174}}', '{{?RFC9420}}', '{{RFC9000}}', '{{GIT}}',
    '{{Section 3 of RFC9420}}', '{{RFC9420, Section 12}}', '{{I-D.ietf-mimi-arch}}',
    '[link](https://example.com/)', '<https://example.com/a>', '[RFC9420]',
    'MUST', 'MUST NOT', 'SHOULD', 'MAY', 'NOT RECOMMENDED', 'OPTIONAL', 'REQUIRED',
    '--', '---', '...', '"quoted"', "'single'", "it's", '&amp;', '&', '<', '>', '\\*',
    '\\_', 'a_b_c', '2 * 3 * 4', 'é', '日本', ' ', 'x y', '™', '—', '–',
    '[^1]', '(((index)))', 'H~2~O', 'x^2^', '$x$', '[text](#intro)', '{{intro}}',
    '<br/>', '<bcp14>MUST</bcp14>', '<em>x</em>', '<xref target="RFC9420"/>', '<tt>t</tt>',
    '{{RFC9420 (the MLS spec)}}', '{{<intro}}', '{{<<intro}}', '{{Sections 3 and 4 of RFC9420}}',
    '{{RFC9420 (Section 5)}}', '[x][RFC9420]', '[RFC9420][]', '![alt](src)', '<!-- c -->',
    '\\\\', '&#x41;', '&nbsp;', '&bogus;', ' -- ', '*em*{:.cls}', '{::comment}x{:/}',
    '(((item, sub)))', '(((!primary)))', '{{{Some Name}}}', '$$x$$', '`` a`b ``', '[t](<u v>)',
    '[t](u "T")', '<mailto:a@b.c>', '<a@b.c>', '***x**y*', '__a__b', '_a_', 'a_b_', '**a *b* c**',
    '[a [b] c](#intro)', '\\[', '\\{', '\\|', '{{RFC9420, Section 2}}', '"', "'",
]

BLOCKS = [
    '> quote\n> more quote', '> quote\n\n> second', '* a\n* b\n\n  * nested\n\n  para',
    '1. one\n2. two\n3. three', '3. start at three\n4. four', 'Term\n: def\n\nTerm 2\n: def 2',
    'Term\n\n: loose def', '| a | b |\n|---|---|\n| c | d |', '| a |\n| b |',
    '|:-:|---:|\n| x | y |', 'a | b\n--|--\nc | d',
    '~~~~ ascii-art\nart\n~~~~\n{: #fig-new title="New"}', '~~~ json\n{"a": 1}\n~~~',
    '    indented code\n    more', '{::comment}\nhidden\n{:/comment}', '^', '***', '- - -',
    'Setext\n------', 'Setext One\n===', '[^1]: Footnote text.', '[ref]: https://example.com "Title"',
    'See [ref] and [text][ref].', '{:qx: gi="blockquote"}', '$$\nx = y\n$$', '<div>html</div>',
    '{::boilerplate bcp14}', '{::boilerplate bcp14+}', '{::boilerplate bcp14info-tagged}',
    '{::boilerplate rfc7942}', '> quote\n{:quote}', '> aside text\n{:aside}', '* item\n{: spacing="compact"}',
    'para with IAL\n{: #para-anchor}', '{: #before}\npara after IAL', '<!-- block comment -->',
    '* {: #li-anchor} item with IAL', '*[ABBR]: <bcp14>\n\nABBR here', '1. a\n\n   b',
    '* a\n\n      code in item', 'x\n\n<?line 5?>\n\ny', '# Level one again\n\ntext',
    '### Deep heading\n\ntext', '#### Deeper {#deeper}\n\ntext', 'Heading with {{RFC9420}}\n---',
]

IALS = [
    '{: #new-anchor}', '{: #intro2}', '{:numbered="false"}', '{: title="A title"}',
    '{: spacing="compact"}', '{:compact}', '{: #fig-x title="Fig & <title>"}', '{:unnumbered}',
    '{:notoc}', '{:removeinrfc}', '{: anchor="anc"}', '{: align="center"}',
    '{: type="a"}', '{: start="3"}', '{: newline="true"}', '{: indent="5"}', '{:quote}',
]

FENCES = ['~~~', '~~~ ascii-art', '~~~ json', '~~~ abnf', '```', '``` rust', '~~~ yaml', '~~~~']


def words(chunk):
    return [m.start() for m in re.finditer(r'(?<=\s)\S', chunk)]


def is_para(c):
    return not re.match(r'^(#|~~~|```|\||\{:|\*\[|    |[*+-] |\d+\. |>)', c)


def mutate_chunk(c, rnd):
    kind = rnd.randrange(22)
    if kind < 6 and is_para(c):
        # insert an inline construct at a word boundary
        pos = words(c)
        p = rnd.choice(pos) if pos else 0
        return c[:p] + rnd.choice(INLINE) + rnd.choice([' ', '', ' ', '\n']) + c[p:]
    if kind == 6 and is_para(c):
        # wrap a word
        ws = list(re.finditer(r'[A-Za-z]+', c))
        if ws:
            w = rnd.choice(ws)
            d = rnd.choice(['*', '**', '`', '_', '__', '"'])
            return c[:w.start()] + d + w.group() + d + c[w.end():]
    if kind == 7 and c.startswith('#'):
        hashes = re.match('#+', c).group()
        n = max(1, min(6, len(hashes) + rnd.choice([-1, 1])))
        return '#' * n + c[len(hashes):]
    if kind == 8 and is_para(c):
        marker = rnd.choice(['* ', '- ', '+ ', '1. ', '3. ', '1) '])
        lines = c.split('\n')
        indent = ' ' * len(marker)
        return marker + lines[0] + ''.join('\n' + rnd.choice([indent, '']) + l for l in lines[1:])
    if kind == 9 and is_para(c):
        lines = c.split('\n')
        return lines[0][:40] + '\n: ' + '\n  '.join(lines[1:] or ['definition'])
    if kind == 10 and is_para(c):
        return '\n'.join('> ' + l for l in c.split('\n'))
    if kind == 11:
        return c + '\n' + rnd.choice(IALS)
    if kind == 12 and re.match('^(~~~|```)', c):
        lines = c.split('\n')
        fence = rnd.choice(FENCES)
        lines[0] = fence
        lines[-1] = re.match('[~`]+', fence).group()
        return '\n'.join(lines)
    if kind == 13:
        lines = c.split('\n')
        if len(lines) > 1:
            i = rnd.randrange(1, len(lines))
            return '\n'.join(lines[:i]) + '\n\n' + '\n'.join(lines[i:])
    if kind == 14:
        lines = c.split('\n')
        i = rnd.randrange(len(lines))
        lines[i] = rnd.choice(['  ', '   ', '    ', '\t']) + lines[i]
        return '\n'.join(lines)
    if kind == 15 and c.startswith('|'):
        lines = c.split('\n')
        return '\n'.join('|'.join(l.split('|')[:-2] + ['']) if l.count('|') > 3 else l
                         for l in lines)
    if kind == 16 and c.startswith('|'):
        lines = c.split('\n')
        if len(lines) > 1:
            lines[1] = re.sub(r'-+', lambda m: rnd.choice([':--', '--:', ':-:', '---']), lines[1])
        return '\n'.join(lines)
    if kind == 17:
        # a random printable character somewhere
        p = rnd.randrange(len(c) + 1)
        return c[:p] + rnd.choice('*_`[](){}<>#!|:\\~^&"\'.-+= ') + c[p:]
    if kind == 18:
        # delete a random span
        if len(c) > 2:
            a = rnd.randrange(len(c))
            b = min(len(c), a + rnd.randrange(1, 12))
            return c[:a] + c[b:]
    if kind == 19 and is_para(c):
        # hard line break
        lines = c.split('\n')
        if len(lines) > 1:
            i = rnd.randrange(len(lines) - 1)
            lines[i] += rnd.choice(['  ', '\\'])
            return '\n'.join(lines)
    if kind == 20 and c.startswith('#'):
        return c.split('\n')[0] + rnd.choice([' {#explicit-id}', ' {#2}', '', ' #', ' {: .x}'])
    if kind == 21 and is_para(c):
        return c.replace('\n', ' ', 1)
    return c


def insert_block(body, rnd):
    i = rnd.randrange(1, len(body) + 1)
    body.insert(i, rnd.choice(BLOCKS))


def mutate_header(h, rnd):
    if rnd.random() < 0.3:
        h = h.replace('date:\n', 'date: %s\n' % rnd.choice(
            ['2026', '2026-01', '2026-12-03', '2025-07-31', '"2026-03"']))
    if rnd.random() < 0.15:
        h = h.replace('category: info', 'category: ' + rnd.choice(['std', 'exp', 'bcp', 'historic']))
    if rnd.random() < 0.1:
        h = re.sub(r'title: ".*"', 'title: "%s"' % rnd.choice(
            ['A & B <test>', 'Short', 'Über naïve “quotes”', 'x' * 90]), h, count=1)
    if rnd.random() < 0.1:
        h = h.replace('abbrev: "Encove Architecture"\n', '')
    if rnd.random() < 0.1:
        h = h.replace('submissiontype: IETF', 'submissiontype: ' + rnd.choice(['IRTF', 'independent', 'IAB']))
    if rnd.random() < 0.1:
        h = h.replace('v: 3\n', 'v: 3\narea: Security\nworkgroup: Encove\n')
    if rnd.random() < 0.1:
        h = h.replace('    email: dirkjan@ochtman.nl\n', '    email: dirkjan@ochtman.nl\n -\n'
                      '    ins: A. Other\n    name: Ann Other\n    org: Example Corp\n'
                      '    city: Amsterdam\n    country: NL\n')
    if rnd.random() < 0.05:
        h = h.replace('    organization: XavaMedia\n', '')
    if rnd.random() < 0.05:
        h = h.replace('number:\n', 'number: 9999\n')
    if rnd.random() < 0.08:
        h = h.replace('    fullname: Dirkjan Ochtman\n', rnd.choice([
            '    name: Dirkjan Ochtman\n', '    ins: D. Ochtman\n    name: Dirkjan Ochtman\n',
            '    name: Jean-Pierre van|der Berg\n', '    fullname: Dirkjan Ochtman\n    role: editor\n',
            '    fullname: Dirkjan Ochtman\n    uri: https://example.com/\n    phone: "+31 1"\n',
            '    fullname: Dirkjan Ochtman\n    street: Main St 1\n    city: Bilthoven\n    code: 1234\n']))
    if rnd.random() < 0.05:
        h = h.replace('v: 3\n', rnd.choice(['v: 3\nconsensus: false\n', 'v: 3\nipr: pre5378Trust200902\n',
                                            'v: 3\npi: [toc]\n', 'v: 3\nkeyword: one\n',
                                            'v: 3\nworkgroup: [A, B]\n', 'v: 3\nupdates: 1234\n']))
    if rnd.random() < 0.05:
        h = h.replace('normative:\n  RFC9420:\n', '')
    if rnd.random() < 0.05:
        h = h.replace('docname: draft-ochtman-encove-architecture-latest',
                      'docname: draft-ochtman-encove-architecture-03')
    return h


def anchors_of(doc):
    out = set(re.findall(r'\{#([\w:.-]+)\}', doc)) | set(re.findall(r'\{:[^}]*#([\w:.-]+)', doc))
    for h in re.findall(r'^#+[ \t]*(.*?)[ \t]*$', doc, flags=re.M):
        h = re.sub(r'\{#.*\}$', '', h).strip()
        g = re.sub(r'^[^a-zA-Z]+', '', h)
        g = re.sub(r'[^a-zA-Z0-9 -]', '', g).replace(' ', '-').lower()
        out.add(re.sub('-+', '-', g))
    return out


def fix_xrefs(doc):
    """Drop {{x}} references to anchors that don't exist (xml2rfc refuses those)"""
    known = anchors_of(doc) | REF_ANCHORS

    def repl(m):
        inner = m.group(1)
        target = re.sub(r'^[!?]', '', inner)
        target = re.sub(r'^(Section|Appendix) [\w.]+ of ', '', target)
        target = target.split(',')[0].strip()
        return m.group(0) if target in known else target
    return re.sub(r'\{\{([^{}]*)\}\}', repl, doc)


def generate(rnd):
    h = mutate_header(HEADER, rnd)
    doc = [h, '--- abstract\n\n']
    doc.append('\n\n'.join(rnd.sample(PARTS['abstract'], rnd.randint(1, len(PARTS['abstract'])))))
    doc.append('\n\n--- middle\n\n')
    n = rnd.randint(2, 18)
    body = [rnd.choice(HEADINGS)] + rnd.sample(POOL, n)
    if rnd.random() < 0.3:
        body.insert(1, '{::boilerplate bcp14-tagged}')
    for _ in range(rnd.choice([0, 1, 2, 3, 5, 8, 12, 20])):
        i = rnd.randrange(len(body))
        body[i] = mutate_chunk(body[i], rnd)
    for _ in range(rnd.choice([0, 0, 1, 2, 4, 6])):
        insert_block(body, rnd)
    if rnd.random() < 0.1 and len(body) > 2:
        i = rnd.randrange(len(body) - 1)
        body[i:i + 2] = [body[i] + '\n' + body[i + 1]]
    if not body[0].startswith('#'):
        body.insert(0, '# Introduction')
    doc.append('\n\n'.join(body))
    if rnd.random() < 0.5:
        doc.append('\n\n--- back\n\n')
        used = set(body)
        back = [c for c in rnd.sample(POOL, 8) if c not in used][:rnd.randint(1, 5)]
        if not back[0].startswith('#'):
            back.insert(0, rnd.choice([h for h in HEADINGS if h not in used] or HEADINGS))
        doc.append('\n\n'.join(back))
    return fix_xrefs(''.join(doc) + '\n')


# Minimization

def check(text, workdir):
    path = os.path.join(workdir, 'case.md')
    with open(path, 'w', encoding='utf-8') as f:
        f.write(text)
    try:
        return compare.compare(path, workdir)
    except Exception as e:  # noqa
        return ('crash', repr(e))


def ddmin(items, test):
    """Minimize a list so that test(list) stays true"""
    n = 2
    while len(items) >= 2:
        size = len(items) // n
        removed = False
        for i in range(n):
            candidate = items[:i * size] + items[(i + 1) * size:]
            if candidate and test(candidate):
                items = candidate
                n = max(n - 1, 2)
                removed = True
                break
        if not removed:
            if n >= len(items):
                break
            n = min(len(items), n * 2)
    return items


def minimize(text, kind, workdir):
    def same(t):
        r = check(t, workdir)
        return r is not None and r[0] == kind

    head, sep, body = text.partition('--- abstract\n')
    # Blocks first, then lines, then header lines
    blocks = re.split(r'\n\n+', body)
    blocks = ddmin(blocks, lambda bs: same(head + sep + '\n\n'.join(bs) + '\n'))
    body = '\n\n'.join(blocks) + '\n'
    lines = body.split('\n')
    lines = ddmin(lines, lambda ls: same(head + sep + '\n'.join(ls)))
    body = '\n'.join(lines)
    hlines = head.split('\n')
    keep = [0, 1] + [i for i, l in enumerate(hlines) if l.startswith('v:')]  # ---, title, v: 3
    rest = [i for i in range(len(hlines)) if i not in keep and hlines[i].strip()]
    rest = ddmin(rest, lambda idx: same('\n'.join(hlines[i] for i in sorted(keep + idx)) + '\n' + sep + body))
    head = '\n'.join(hlines[i] for i in sorted(keep + rest)) + '\n'
    final = head + sep + body
    return final, check(final, workdir)


def worker(args):
    wid, seconds, seed = args
    rnd = random.Random(seed)
    workdir = tempfile.mkdtemp(prefix='fuzz%d-' % wid)
    stats = {'same': 0, 'skip': 0, 'diff': 0}
    deadline = time.time() + seconds
    while time.time() < deadline:
        text = generate(rnd)
        r = check(text, workdir)
        if r is None:
            stats['same'] += 1
            continue
        if r[0] == 'skip':
            stats['skip'] += 1
            continue
        stats['diff'] += 1
        mini, r2 = minimize(text, r[0], workdir)
        if r2 is None or r2[0] != r[0]:
            mini, r2 = text, r
        digest = hashlib.sha1(mini.encode()).hexdigest()[:10]
        os.makedirs(FOUND, exist_ok=True)
        with open(os.path.join(FOUND, digest + '.md'), 'w', encoding='utf-8') as f:
            f.write(mini)
        with open(os.path.join(FOUND, digest + '.txt'), 'w', encoding='utf-8') as f:
            f.write('%s: %s\n' % r2)
        print('[%d] %s %s: %s' % (wid, digest, r2[0], r2[1].split('\n')[0][:200]), flush=True)
        if os.environ.get('FUZZ_STOP_ON_DIFF'):
            break
    return stats


def main():
    seconds = 300
    workers = 2
    seed = int(time.time())
    args = sys.argv[1:]
    while args:
        a = args.pop(0)
        if a == '--seconds':
            seconds = int(args.pop(0))
        elif a == '--workers':
            workers = int(args.pop(0))
        elif a == '--seed':
            seed = int(args.pop(0))
    start = time.time()
    with multiprocessing.Pool(workers) as pool:
        results = pool.map(worker, [(i, seconds, seed * 100 + i) for i in range(workers)])
    total = {k: sum(r[k] for r in results) for k in results[0]}
    print('done in %ds: %s' % (time.time() - start, total), flush=True)


if __name__ == '__main__':
    main()
