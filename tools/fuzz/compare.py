"""Differential testing of rfc-tools against kramdown-rfc + xml2rfc.

Our XML must be valid against v3.rng; the HTML from both pipelines must be identical.

compare.py <input.md> [--keep]: exit 0 if outputs match, 1 on a difference (printed), 2 if
rfc-tools fails where the reference succeeds, 3 if the reference fails (a skip). With --keep,
the intermediate files are copied to $KEEP_DIR (default: <tmp>/rfc-tools-compare).

Needs kramdown-rfc on the PATH and xml2rfc (3.35.0) and lxml importable; rfc-tools is taken
from target/release (override with $RFCTOOLS), cached references from tests/kramdown/refcache
(override with $REFCACHE).
"""
import copy, io, os, re, shutil, subprocess, sys, tempfile, datetime, json

import lxml.etree as ET
import xml2rfc
from xml2rfc.writers.base import default_options

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
RFCTOOLS = os.environ.get('RFCTOOLS', os.path.join(ROOT, 'target', 'release', 'rfc-tools'))
REFCACHE = os.environ.get('REFCACHE', os.path.join(ROOT, 'tests', 'kramdown', 'refcache'))
KEEP = os.environ.get('KEEP_DIR', os.path.join(tempfile.gettempdir(), 'rfc-tools-compare'))


def today():
    # kramdown-rfc dates the document from the UTC clock; read it per comparison so a run
    # that crosses midnight doesn't report spurious expiry differences
    return datetime.datetime.now(datetime.timezone.utc).date()

ENV = dict(os.environ, KRAMDOWN_OFFLINE='1', KRAMDOWN_REFCACHEDIR=REFCACHE, KRAMDOWN_REFCACHE_QUIET='1')


class RefFailed(Exception):
    pass


def kramdown(md_path):
    r = subprocess.run(['kramdown-rfc', md_path], capture_output=True, env=ENV, timeout=60)
    if r.returncode != 0 or not r.stdout.strip():
        raise RefFailed('kramdown-rfc: ' + r.stderr.decode(errors='replace')[-500:])
    if b'BROKEN REFERENCE' in r.stdout:
        raise RefFailed('broken reference')
    return r.stdout


def options():
    opts = copy.deepcopy(default_options)
    opts.date = today()
    opts.no_network = True
    opts.quiet = True
    opts.legacy_date_format = False
    opts.html = True
    return opts


def parse(xml_path, opts):
    parser = xml2rfc.XmlRfcParser(xml_path, quiet=True, options=opts, no_network=True)
    return parser.parse(remove_comments=False, quiet=True, add_xmlns=True)


def xml2rfc_html(xml_path):
    """What `xml2rfc --html` does (run.py); errors that xml2rfc only logs count as failure"""
    saved, saved_log = sys.stderr, xml2rfc.log.write_err
    sys.stderr = xml2rfc.log.write_err = io.StringIO()
    try:
        try:
            html = _xml2rfc_html(xml_path)
        except RefFailed as e:
            raise RefFailed('%s; log: %s' % (e, ' | '.join([l[-150:] for l in sys.stderr.getvalue().split('\n') if 'Error' in l][:3])))
        log = sys.stderr.getvalue()
    finally:
        sys.stderr, xml2rfc.log.write_err = saved, saved_log
    errors = [l for l in log.split('\n') if 'Error' in l]
    if errors:
        raise RefFailed('xml2rfc: ' + ' | '.join(e[-150:] for e in errors[:3]))
    return html


def _xml2rfc_html(xml_path):
    opts = options()
    out = xml_path + '.html'
    opts.output_filename = out
    try:
        xmlrfc = parse(xml_path, opts)
        # run.py: options.rfc is the document's number
        opts.rfc = xmlrfc.tree.getroot().get('number')
        if not xmlrfc.tree.getroot().get('prepTime'):
            xmlrfc.tree = xml2rfc.V2v3XmlWriter(xmlrfc, options=opts, date=today()).convert2to3()
            prep = xml2rfc.PrepToolWriter(xmlrfc, options=opts, date=today(), liberal=True,
                                          keep_pis=[xml2rfc.V3_PI_TARGET])
            xmlrfc.tree = prep.prep()
            if prep.errors:
                raise RefFailed('prep errors')
        writer = xml2rfc.HtmlWriter(xmlrfc, options=opts, date=today())
        writer.write(out)
        if writer.errors:
            raise RefFailed('xml2rfc errors: %s' % writer.errors[:3])
    except RefFailed:
        raise
    except BaseException as e:
        raise RefFailed('xml2rfc: %r' % e)
    return open(out, encoding='utf-8').read()


def v3(xml_path):
    """The document after xml2rfc's v2→v3 conversion (also for documents that say version="3")"""
    opts = options()
    xmlrfc = parse(xml_path, opts)
    xmlrfc.tree.getroot().attrib.pop('version', None)
    tree = xml2rfc.V2v3XmlWriter(xmlrfc, options=opts, date=today()).convert2to3()
    return tree.getroot() if hasattr(tree, 'getroot') else tree


RNG = ET.RelaxNG(ET.parse(os.path.join(os.path.dirname(xml2rfc.__file__), 'data', 'v3.rng')))


def validate(path):
    """None if our XML is valid against xml2rfc's v3 schema, otherwise the first errors"""
    try:
        doc = ET.parse(path)
    except ET.XMLSyntaxError as e:
        return 'not well-formed: %s' % e
    if RNG.validate(doc):
        return None
    return 'schema: ' + '; '.join('%d: %s' % (e.line, e.message) for e in list(RNG.error_log)[:5])


def norm_html(s, name):
    s = re.sub(r'<meta (name="generator" content|content="[^"]*" name)="[^"]*">\n', '', s)
    s = re.sub(r'<!-- Generator version information:.*?-->\n', '', s, flags=re.S)
    s = s.replace('href="%s"' % name, 'href="SOURCE"')
    return s


def norm_tree(e):
    """(tag, attrs, children/text) with comments, PIs and whitespace normalized"""
    def text(t):
        return re.sub(r'\s+', ' ', t or '')
    items = []
    if e.text:
        items.append(text(e.text))
    for c in e:
        if isinstance(c.tag, str):
            items.append(norm_tree(c))
        if c.tail:
            items.append(text(c.tail))
    # merge adjacent text, drop whitespace-only
    merged = []
    for i in items:
        if isinstance(i, str) and merged and isinstance(merged[-1], str):
            merged[-1] += i
        else:
            merged.append(i)
    merged = [m if not isinstance(m, str) else re.sub(' +', ' ', m) for m in merged]
    merged = [m for m in merged if not (isinstance(m, str) and m.strip() == '')]
    if merged and isinstance(merged[0], str):
        merged[0] = merged[0].lstrip()
    if merged and isinstance(merged[-1], str):
        merged[-1] = merged[-1].rstrip()
    attrs = dict(e.attrib)
    attrs.pop('{http://www.w3.org/XML/1998/namespace}base', None)
    return (e.tag, tuple(sorted(attrs.items())), tuple(merged))


def first_diff(a, b, path='/rfc'):
    if a == b:
        return None
    if isinstance(a, str) or isinstance(b, str):
        return '%s: %r\n  vs %r' % (path, a if isinstance(a, str) else a[0], b if isinstance(b, str) else b[0])
    if a[0] != b[0] or a[1] != b[1]:
        return '%s: <%s %s>\n  vs <%s %s>' % (path, a[0], dict(a[1]), b[0], dict(b[1]))
    for i, (x, y) in enumerate(zip(a[2], b[2])):
        tag = x[0] if isinstance(x, tuple) else '#text'
        d = first_diff(x, y, '%s/%s[%d]' % (path, tag, i))
        if d:
            return d
    return '%s: %d vs %d items; ours ends %r, theirs %r' % (
        path, len(a[2]), len(b[2]), a[2][len(b[2]):][:2], b[2][len(a[2]):][:2])


def html_diff(ours, theirs):
    a, b = ours.split('\n'), theirs.split('\n')
    for i, (x, y) in enumerate(zip(a, b)):
        if x != y:
            return 'line %d:\n  ours:   %s\n  theirs: %s' % (i + 1, x[:300], y[:300])
    return 'length: %d vs %d lines' % (len(a), len(b))


def compare(md_path, workdir):
    """None if equivalent or the reference fails; otherwise (kind, message)"""
    try:
        kd = kramdown(md_path)
    except RefFailed as e:
        return ('skip', str(e))
    kd_path = os.path.join(workdir, 'theirs.xml')
    open(kd_path, 'wb').write(kd)
    try:
        theirs_html = xml2rfc_html(kd_path)
    except RefFailed as e:
        return ('skip', str(e))

    our_xml_path = os.path.join(workdir, 'ours.xml')
    r = subprocess.run([RFCTOOLS, 'xml', md_path, '--refcache', REFCACHE, '-o', our_xml_path],
                       capture_output=True, timeout=60)
    if r.returncode != 0:
        return ('error', 'rfc-tools xml failed: ' + r.stderr.decode(errors='replace')[-800:])
    r = subprocess.run([RFCTOOLS, 'html', md_path, '--refcache', REFCACHE, '--date', today().isoformat(),
                        '--source-name', 'theirs.xml', '-o', os.path.join(workdir, 'ours.html')],
                       capture_output=True, timeout=60)
    if r.returncode != 0:
        return ('error', 'rfc-tools html failed: ' + r.stderr.decode(errors='replace')[-800:])
    ours_html = open(os.path.join(workdir, 'ours.html'), encoding='utf-8').read()

    err = validate(our_xml_path)
    if err:
        return ('xml', err)
    ours_n, theirs_n = norm_html(ours_html, 'theirs.xml'), norm_html(theirs_html, 'theirs.xml')
    if ours_n != theirs_n:
        # Tell frontend bugs (our XML renders differently in xml2rfc too) from renderer bugs
        x2r_path = os.path.join(workdir, 'ours.x2r.xml')
        shutil.copy(our_xml_path, x2r_path)
        try:
            x2r_n = norm_html(xml2rfc_html(x2r_path).replace('ours.x2r.xml', 'theirs.xml'), 'theirs.xml')
        except RefFailed as e:
            return ('render', 'xml2rfc fails on our XML: %s' % e)
        if x2r_n != ours_n:
            return ('render', html_diff(ours_n, x2r_n))
        return ('html', html_diff(ours_n, theirs_n))
    return None


def dump(t, indent=0, out=None):
    out = [] if out is None else out
    if isinstance(t, str):
        out.append(' ' * indent + repr(t))
        return out
    out.append(' ' * indent + '<%s %s>' % (t[0], ' '.join('%s=%r' % kv for kv in t[1])))
    for c in t[2]:
        dump(c, indent + 2, out)
    return out


if __name__ == '__main__' and '--dump' in sys.argv:
    # compare.py --dump ours.xml theirs.xml: normalized trees, for diffing
    os.makedirs(KEEP, exist_ok=True)
    for path, out in [(sys.argv[2], os.path.join(KEEP, 'ours.norm')),
                      (sys.argv[3], os.path.join(KEEP, 'theirs.norm'))]:
        open(out, 'w').write('\n'.join(dump(norm_tree(v3(path)))) + '\n')
    sys.exit(0)

if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as d:
        r = compare(sys.argv[1], d)
        if r:
            print(r[0] + ': ' + r[1])
            if '--keep' in sys.argv:
                # The intermediate files, for a closer look
                os.makedirs(KEEP, exist_ok=True)
                for name in os.listdir(d):
                    shutil.copy(os.path.join(d, name), KEEP)
                print('outputs kept in ' + KEEP)
            sys.exit({'error': 2, 'skip': 3}.get(r[0], 1))
        print('same')
