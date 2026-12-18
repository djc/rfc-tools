#!/bin/sh
# addcase.sh <found-id> <case-name>: turn a minimized fuzz finding (found/<id>.md) into a
# regression case in tests/kramdown/cases, with its golden HTML from kramdown-rfc + xml2rfc
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
cp "${FOUND_DIR:-$here/found}/$1.md" "$root/tests/kramdown/cases/$2.md"
cd "$root" && "${PYTHON:-python3}" tools/kramdown-golden.py "$2"
