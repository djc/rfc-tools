#!/usr/bin/env python3
"""Generate the expected HTML for the kramdown-rfc regression tests.

    kramdown-golden.py [name ...]

For each tests/kramdown/cases/<name>.md (all of them if no names are given), runs
kramdown-rfc 1.7.43 and then xml2rfc 3.35.0 the way `xml2rfc --html` does, and writes
tests/kramdown/expected/<name>.html. "Today" is pinned to 2026-12-13 for both, references come
from tests/kramdown/refcache, and nothing is fetched from the network.

Needs `kramdown-rfc` (with Ruby) on PATH and xml2rfc importable.
"""
import copy
import datetime
import io
import os
import subprocess
import sys
import tempfile

import xml2rfc
from xml2rfc.writers.base import default_options

# A normalized path: xml2rfc only inlines its metadata script when the output path has no '..'
ROOT = os.path.realpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'tests', 'kramdown'))
TODAY = datetime.date(2026, 12, 13)
PIN_DATE = (
    'require "date"; class Date; def self.today; Date.new(%d, %d, %d); end; end; '
    'load Gem.bin_path("kramdown-rfc2629", "kramdown-rfc")' % (TODAY.year, TODAY.month, TODAY.day)
)


def kramdown(md_path):
    env = dict(os.environ, KRAMDOWN_OFFLINE='1', KRAMDOWN_REFCACHEDIR=os.path.join(ROOT, 'refcache'),
               KRAMDOWN_REFCACHE_QUIET='1', KRAMDOWN_NO_SOURCE='1')
    r = subprocess.run(['ruby', '-e', PIN_DATE, md_path], capture_output=True, env=env, check=True)
    if b'BROKEN REFERENCE' in r.stdout:
        raise SystemExit('%s: a reference is missing from the refcache' % md_path)
    return r.stdout


def xml2rfc_html(xml_path, out_path):
    opts = copy.deepcopy(default_options)
    opts.date = TODAY
    opts.no_network = True
    opts.quiet = True
    opts.legacy_date_format = False
    opts.html = True
    opts.output_filename = out_path
    saved, sys.stderr = sys.stderr, io.StringIO()
    try:
        parser = xml2rfc.XmlRfcParser(xml_path, quiet=True, options=opts, no_network=True)
        xmlrfc = parser.parse(remove_comments=False, quiet=True, add_xmlns=True)
        # run.py: options.rfc is the document's number
        opts.rfc = xmlrfc.tree.getroot().get('number')
        xmlrfc.tree = xml2rfc.V2v3XmlWriter(xmlrfc, options=opts, date=TODAY).convert2to3()
        prep = xml2rfc.PrepToolWriter(xmlrfc, options=opts, date=TODAY, liberal=True,
                                      keep_pis=[xml2rfc.V3_PI_TARGET])
        xmlrfc.tree = prep.prep()
        xml2rfc.HtmlWriter(xmlrfc, options=opts, date=TODAY).write(out_path)
        log = sys.stderr.getvalue()
    finally:
        sys.stderr = saved
    errors = [line for line in log.split('\n') if 'Error' in line]
    if errors:
        raise SystemExit('%s: %s' % (xml_path, errors[0]))


def main():
    names = sys.argv[1:] or sorted(f[:-3] for f in os.listdir(os.path.join(ROOT, 'cases'))
                                   if f.endswith('.md'))
    os.makedirs(os.path.join(ROOT, 'expected'), exist_ok=True)
    for name in names:
        with tempfile.TemporaryDirectory() as tmp:
            # The HTML links to the XML by name, so the XML is called <name>.xml
            xml_path = os.path.join(tmp, name + '.xml')
            with open(xml_path, 'wb') as f:
                f.write(kramdown(os.path.join(ROOT, 'cases', name + '.md')))
            xml2rfc_html(xml_path, os.path.join(ROOT, 'expected', name + '.html'))
        print(name)


if __name__ == '__main__':
    main()
