# rfc-tools

A Rust port of [kramdown-rfc] and [xml2rfc]: one library and binary that turns kramdown-rfc
Markdown into RFCXML v3, and RFCXML into HTML that matches xml2rfc's byte for byte.

```sh
rfc-tools xml draft.md -o draft.xml                 # Markdown to RFCXML
rfc-tools html draft.xml -o draft.html              # RFCXML to HTML, like xml2rfc --html
rfc-tools check draft.xml --cache refs/             # load an RFCXML document
```

As a library:

```rust
use rfc_tools::{HtmlOptions, MarkdownOptions, to_xml};

let rfc = MarkdownOptions::default().parse(&markdown)?;
let xml = to_xml(&rfc)?;
let html = HtmlOptions::default().render(rfc)?;
```

`LoadOptions` reads RFCXML (with entities, includes and a reference cache); `MarkdownError`
and `XmlError` can render themselves as compiler-style diagnostics.

## Design

- `xml`: the RFCXML v3 model. `xml/model.rs` is generated from xml2rfc's RELAX NG schema by
  `tools/gen-model.py`: one struct per element, attributes as strings, and an ordered
  `Vec<Content<…Child>>` that keeps text (including whitespace) interleaved with the allowed
  child elements, since xml2rfc's output depends on both. instant-xml (de)serializes it; the
  `element!` macro in `xml/mixed.rs` provides the impls, and a generic `Node` trait gives
  schema-wide access (walks, attributes by name) for the preptool. `xml/load.rs` does what lxml
  does for xml2rfc at parse time: DTD entities, `xi:include`, `<?rfc include?>`, references from
  a cache directory.
- `markdown`: the kramdown-rfc frontend. Splits the document at `--- abstract`/`--- middle`/
  `--- back`/`--- note_*` markers, reads the YAML header with serde-saphyr, and rewrites
  citations (`{{RFC1234}}`) as kramdown-rfc does. `markdown/kramdown` is a port of kramdown's
  own parser, written with winnow rather than regular expressions: a block pass (paragraphs,
  lists, definition lists, tables, code blocks, block HTML, attribute lists, link, footnote and
  abbreviation definitions) and a span pass (emphasis, code, links, xrefs, inline HTML,
  footnotes, smart quotes, entities, ...), producing a typed AST. `markdown/convert.rs` turns
  that into the RFCXML model directly. The goal is not to reproduce kramdown-rfc's XML but
  RFCXML that is valid per the schema and renders to the same HTML: where kramdown-rfc emits
  v2-isms that xml2rfc converts (`<list>`, `<vspace>`, `<texttable>`, mixed content in
  `<dd>`), the converter produces the v3 result of that conversion.
- `prep`: the passes xml2rfc runs before rendering, on the typed model. `prep/v2v3.rs` is the
  part of its v2→v3 converter that matters for v3 documents without `version="3"` (such as
  kramdown-rfc's output), `prep/preptool.rs` and friends its
  preptool (RFC 7998: defaults, boilerplate, numbering, `derivedContent`, ToC, index, ...).
  xml2rfc edits its tree through lxml, where text lives in `.text` and `.tail`; `xml/tree.rs`
  gives the same view of typed content (`Lx`) so these ports can follow xml2rfc closely.
- `html`: the port of xml2rfc's v3 HTML writer. It reads the prepped document through an
  lxml-style index (`html/xtree.rs`, for parents and siblings) and builds an lxml-style HTML tree
  (`html/tree.rs`), as xml2rfc does. `html/dom.rs` reproduces lxml/libxml2's HTML
  serialization exactly. Postal addresses use country data from pycountry and i18naddress,
  generated into `html/postal_data.rs` by `tools/gen-postal.py`.

## Status

- Markdown: the whole pipeline (Markdown → RFCXML → HTML) produces the same HTML as
  kramdown-rfc followed by xml2rfc 3.35.0, and the RFCXML validates against xml2rfc's
  `v3.rng`. `tests/kramdown.rs` checks this for the Encove draft and a set of regression cases
  (`tests/kramdown/cases`, goldens made by `tools/kramdown-golden.py`).
- All xml2rfc test inputs load into the typed model and round-trip unchanged.
- HTML: the 12 v3 golden cases from xml2rfc's test suite (`tests/xml2rfc.rs`) render byte for
  byte, covering drafts and RFCs, documents with and without `version="3"`, and prepped input.
  RFCXML v2 input is out of scope.
- Errors point into the input, compiler style. For Markdown, at the construct in question; for
  RFCXML, at the element, attribute or reference (through entities and includes) that is
  wrong, or at a syntax error:

  ```text
  error: <frob> is not allowed in <t>
   --> draft.xml:7:41
    |
  7 |   <t>see &bad; here</t>
    |          ^^^^^
  ```
- Not supported (an error, not a silent difference): images, math blocks, `{::nomarkdown}`,
  raw XML sections, footnotes with more than one paragraph, abbreviations other than BCP 14
  keywords, diagram tools (`goat`, `aasvg`, ...), `pre=`/`post=` code block processing,
  `venue`/`contributor`/`ref`/`entity`/`bibxml` in the YAML header, and fetching bibxml
  references (the Markdown frontend generates stubs; RFCXML input reads them from `--cache`
  directories). Also not yet: text and PDF output, `src` attributes other than local files.

## Differential fuzzing

`tools/fuzz/fuzz.py` mutates documents built from the Encove draft and compares rfc-tools with
kramdown-rfc + xml2rfc (`tools/fuzz/compare.py`): our RFCXML must validate, and the HTML must
be byte-identical. Cases where kramdown-rfc or xml2rfc fail are skipped. Differences are
minimized into `tools/fuzz/found/`; `tools/fuzz/addcase.sh` turns one into a regression case.

```sh
cargo build --release
python3 tools/fuzz/fuzz.py --seconds 380 --seed 1
```

`tools/` has the generators for the derived Rust sources (`gen-model.py`,
`gen-boilerplate.py`, `gen-postal.py`) and the scripts that built and verified the xml2rfc
fixtures.

`tests/xml2rfc/README.md` describes the xml2rfc fixtures and how they were verified.

[kramdown-rfc]: https://github.com/cabo/kramdown-rfc
[xml2rfc]: https://github.com/ietf-tools/xml2rfc
