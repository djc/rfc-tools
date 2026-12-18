#!/usr/bin/env python3
"""Run the real xml2rfc on every golden test case and dump its intermediate results.

For each case in tests/xml2rfc.rs this writes, to <output dir>:

- <golden>.html: xml2rfc's HTML, with "today" pinned like the Rust harness does
- <golden>.json: the HTML element tree xml2rfc built, just before serialization
- <golden>.prepped.xml: the prepped document the HTML writer worked from, before it rendered
  it (rendering changes the tree a little)

The JSON trees are what tests/xml2rfc/trees/ holds (for a few small cases). Comparing our own
trees and prepped documents against these is the easiest way to debug the port. Running this
also verifies the fixtures: each .html should equal its golden apart from version lines (and,
for .v2v3.xml inputs, the source file name in the rel="alternate" link).

Run it with the Python that has xml2rfc installed:

    python tools/dump-xml2rfc.py <output dir>
"""
import datetime
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
FIXTURES = os.path.join(HERE, '..', 'tests', 'xml2rfc')

V3HTML = ['--html', '--v3', '--external-css', '--external-js', '--strict', '--legacy-date-format',
          '--rfc-reference-base-url', 'https://rfc-editor.org/rfc', '--id-reference-base-url',
          'https://datatracker.ietf.org/doc/html/', '--no-inline-version']
HTML = ['--html', '--strict']
PREPPED = ['--html', '--external-css', '--external-js', '--legacy-date-format', '--no-inline-version']

CASES = [
    ('draft-miek-test.v2v3.xml', 'draft-miek-test.v3.html', V3HTML),
    ('draft-miek-test.v2v3.xml', 'draft-miek-test.html', HTML),
    ('draft-v3-features.prepped.xml', 'draft-v3-features.prepped.html', PREPPED),
    ('elements.xml', 'elements.v3.html', V3HTML),
    ('indexes.xml', 'indexes.v3.html', V3HTML),
    ('no-toc.xml', 'no-toc.v3.html', V3HTML),
    ('rfc7911.v2v3.xml', 'rfc7911.v3.html', V3HTML),
    ('rfc7911.v2v3.xml', 'rfc7911.html', HTML),
    ('rfc99999.xml', 'rfc99999.v3.html', V3HTML),
    ('rfc99999.xml', 'rfc99999.html', HTML),
    ('sourcecode.xml', 'sourcecode.v3.html', V3HTML),
    ('rfc9001.canonical.xml', 'rfc9001.canonical.html', PREPPED),
]


def dump_one(out, args):
    """Runs inside a child process: patch xml2rfc's HTML writer, then run xml2rfc"""
    import lxml.etree as ET
    import xml2rfc.run
    import xml2rfc.writers.html as H
    import xml2rfc.writers.preptool as P

    original = H.HtmlWriter.html
    prepped = {}
    original_prep = P.PrepToolWriter.prep

    def prep(self):
        tree = original_prep(self)
        prepped['xml'] = ET.tostring(tree, encoding='utf-8')
        return tree

    P.PrepToolWriter.prep = prep

    def node(e):
        if e.tag is ET.Comment:
            return {'comment': e.text, 'tail': e.tail}
        parent = e.getparent()
        inherited = parent.nsmap if parent is not None else {}
        return {
            'tag': e.tag,
            'prefix': e.prefix,
            'nsdef': [[k, v] for k, v in e.nsmap.items() if inherited.get(k) != v],
            'attrs': [[k, v] for k, v in e.attrib.items()],
            'text': e.text,
            'tail': e.tail,
            'children': [node(c) for c in e],
        }

    def html(self, html_tree=None):
        if html_tree is None:
            html_tree = self.html_tree()
        text = original(self, html_tree)
        with open(out + '.json', 'w') as f:
            json.dump(node(html_tree), f, ensure_ascii=False)
        with open(out + '.html', 'w') as f:
            f.write(text)
        with open(out + '.prepped.xml', 'wb') as f:
            f.write(prepped.get('xml') or ET.tostring(self.root.getroottree(), encoding='utf-8'))
        return text

    H.HtmlWriter.html = html
    sys.argv = ['xml2rfc'] + args
    xml2rfc.run.main()


def main(outdir):
    os.makedirs(outdir, exist_ok=True)
    for source, golden, flags in CASES:
        text = open(os.path.join(FIXTURES, 'valid', golden)).read()
        m = re.search(r'<dd class="expires"><time datetime="(\d+)-(\d+)-(\d+)"', text)
        date = []
        if m:
            today = datetime.date(*map(int, m.groups())) - datetime.timedelta(days=185)
            date = ['--date', today.isoformat()]
        cache = os.path.join(FIXTURES, 'cache', source.split('.')[0])
        args = ['--skip-config', '--allow-local-file-access', '--cache', cache, '--no-network',
                *flags, *date, os.path.join(FIXTURES, 'input', source), '--out', os.devnull]
        out = os.path.join(outdir, golden)
        result = subprocess.run([sys.executable, __file__, '--child', out, *args],
                                capture_output=True, text=True)
        ok = os.path.exists(out + '.json')
        print('ok ' if ok else 'ERR', golden, '' if ok else result.stderr[-1000:])


if __name__ == '__main__':
    if sys.argv[1] == '--child':
        dump_one(sys.argv[2], sys.argv[3:])
    else:
        main(sys.argv[1])
