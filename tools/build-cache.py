#!/usr/bin/env python3
"""Build an offline bibxml cache for the xml2rfc test inputs.

The upstream tests fetch references from bib.ietf.org into tests/cache. The golden *.prepped.xml
files contain those references fully resolved, so this extracts them instead: by the xml:base
that records where an included element came from, or else by anchor. Attributes that the
preptool adds (and reference.rng rejects) are stripped; the preptool adds them back.

Each input gets its own cache directory (<output dir>/<stem>/), because the goldens were
generated at different times against different versions of the bib.ietf.org data. References
come from the input's own prepped golden when there is one, otherwise from any other.

Usage: build-cache.py <xml2rfc checkout> <output dir> <input.xml>...
"""
import glob, os, re, subprocess, sys
import lxml.etree as ET

XB = '{http://www.w3.org/XML/1998/namespace}base'
repo, out, inputs = sys.argv[1], sys.argv[2], sys.argv[3:]
os.makedirs(out, exist_ok=True)
schemas = {
    'reference': ET.RelaxNG(ET.parse(os.path.join(repo, 'xml2rfc/data/reference.rng'))),
    'referencegroup': ET.RelaxNG(ET.parse(os.path.join(repo, 'xml2rfc/data/referencegroup.rng'))),
}

def stem(path):
    name = os.path.basename(path)
    for suffix in ('.xml', '.prepped', '.v2v3', '.canonical'):
        name = name[:-len(suffix)] if name.endswith(suffix) else name
    return name


def index(path):
    by_base, by_anchor = {}, {}
    try:
        tree = ET.parse(path, ET.XMLParser(huge_tree=True))
    except ET.XMLSyntaxError:
        return by_base, by_anchor  # rfc6787.prepped.xml contains merge conflict markers
    for el in tree.iter('reference', 'referencegroup'):
        base = el.get(XB)
        if base and 'reference.' in base:
            by_base.setdefault(os.path.basename(base), el)
        if el.getparent().tag in ('references', 'referencegroup'):
            by_anchor.setdefault(el.get('anchor'), el)
    return by_base, by_anchor


goldens = [(stem(p), index(p)) for p in sorted(glob.glob(os.path.join(repo, 'tests/valid/*.prepped.xml')))]


def inline_references(path):
    """References written inline in the original v2 source of a .v2v3.xml input

    xml2rfc's --add-xinclude conversion replaced these with includes, but the HTML goldens were
    rendered from the inline data.
    """
    if not path.endswith('.v2v3.xml'):
        return {}
    original = os.path.join(repo, 'tests/input', os.path.basename(path).replace('.v2v3.xml', '.xml'))
    converted = os.path.join(out, os.path.basename(path) + '.tmp')
    xml2rfc = os.path.join(os.path.dirname(sys.executable), 'xml2rfc')
    result = subprocess.run([xml2rfc, '--skip-config', '--no-network', '--quiet', '--v2v3',
                             original, '--out', converted], capture_output=True)
    if result.returncode != 0:
        return {}  # e.g. references pulled in through entities, which need the network
    tree = ET.parse(converted, ET.XMLParser(resolve_entities=False, load_dtd=False))
    os.unlink(converted)
    return {el.get('anchor'): el for el in tree.iter('reference')}


def find(name, preferred, inline):
    core = name[len('reference.'):-len('.xml')]
    for anchor in (core.replace('.', '', 1), core):
        if anchor in inline:
            return inline[anchor]
    order = [g for s, g in goldens if s == preferred] + [g for s, g in goldens if s != preferred]
    for by_base, _ in order:
        if name in by_base:
            return by_base[name]
    for _, by_anchor in order:
        for anchor in (core.replace('.', '', 1), core):
            if anchor in by_anchor:
                return by_anchor[anchor]
    return None


total = 0
for path in inputs:
    text = open(path, encoding='utf-8', errors='replace').read()
    wanted = set()
    for m in re.findall(r'"([^"\s<>]*reference\.[^"\s<>]*?)(?:\.xml)?"', text):
        wanted.add(os.path.basename(m) + '.xml')
    if not wanted:
        continue
    inline = inline_references(path)
    dest = os.path.join(out, stem(path))
    os.makedirs(dest, exist_ok=True)
    for name in sorted(wanted):
        el = find(name, stem(path), inline)
        if el is None:
            print(f'missing: {name} for {path}')
            continue
        doc = ET.ElementTree(ET.fromstring(ET.tostring(el)))
        for sub in doc.iter():
            for key in ('derivedAnchor', 'quoteTitle', XB):
                sub.attrib.pop(key, None)
        schema = schemas[doc.getroot().tag]
        while not schema.validate(doc):
            m = re.search(r'Invalid attribute (\S+) for element (\S+)', schema.error_log.last_error.message)
            if not m:
                sys.exit(f'{name}: {schema.error_log.last_error.message}')
            for sub in doc.iter(m.group(2)):
                sub.attrib.pop(m.group(1), None)
        doc.getroot().tail = None
        doc.write(os.path.join(dest, name), encoding='UTF-8', xml_declaration=True)
        total += 1

print(f'{total} references written to {out}')
