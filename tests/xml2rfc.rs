use std::{
    fs::{read_dir, read_to_string},
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use rfc_tools::{Date, HtmlOptions, LoadOptions, to_xml};

macro_rules! golden {
    ($($name:ident: $input:literal => $golden:literal, $flags:ident;)*) => {
        $(
            #[test]
            fn $name() -> anyhow::Result<()> {
                run($input, $golden, Flags::$flags)
            }
        )*
    };
}

/// The xml2rfc flag sets used by its Makefile
#[derive(Clone, Copy)]
enum Flags {
    /// `tests/out/%.html`: `--html --strict`
    Html,
    /// `tests/out/%.v3.html`
    ///
    /// External CSS/JS, legacy dates, explicit reference base URLs, no inline version.
    V3Html,
    /// HTML from prepped or canonical XML: external CSS/JS, legacy dates, no inline version
    Prepped,
}

impl Flags {
    fn options(self) -> HtmlOptions {
        let defaults = HtmlOptions::default();
        match self {
            Self::Html => defaults,
            Self::V3Html => HtmlOptions {
                external_css: true,
                external_js: true,
                legacy_date_format: true,
                inline_version: false,
                rfc_reference_base_url: "https://rfc-editor.org/rfc".to_owned(),
                id_reference_base_url: "https://datatracker.ietf.org/doc/html/".to_owned(),
                ..defaults
            },
            Self::Prepped => HtmlOptions {
                external_css: true,
                external_js: true,
                legacy_date_format: true,
                inline_version: false,
                ..defaults
            },
        }
    }
}

golden! {
    draft_miek_test_v3: "draft-miek-test.v2v3.xml" => "draft-miek-test.v3.html", V3Html;
    draft_miek_test: "draft-miek-test.v2v3.xml" => "draft-miek-test.html", Html;
    draft_v3_features_prepped: "draft-v3-features.prepped.xml" => "draft-v3-features.prepped.html", Prepped;
    elements_v3: "elements.xml" => "elements.v3.html", V3Html;
    indexes_v3: "indexes.xml" => "indexes.v3.html", V3Html;
    no_toc_v3: "no-toc.xml" => "no-toc.v3.html", V3Html;
    rfc7911_v3: "rfc7911.v2v3.xml" => "rfc7911.v3.html", V3Html;
    rfc7911: "rfc7911.v2v3.xml" => "rfc7911.html", Html;
    rfc99999_v3: "rfc99999.xml" => "rfc99999.v3.html", V3Html;
    rfc99999: "rfc99999.xml" => "rfc99999.html", Html;
    sourcecode_v3: "sourcecode.xml" => "sourcecode.v3.html", V3Html;
    rfc9001_canonical: "rfc9001.canonical.xml" => "rfc9001.canonical.html", Prepped;
}

/// Every input loads and round-trips through the typed model
///
/// Loading resolves entities, includes and references from the cache.
#[test]
fn inputs_load() -> anyhow::Result<()> {
    let mut inputs = read_dir(Path::new(DIR).join("input"))?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()?;
    inputs.retain(|p| p.extension().is_some_and(|e| e == "xml"));
    inputs.sort();
    assert_eq!(inputs.len(), 9);

    for path in inputs {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let rfc = load_options(&name)
            .read(&path)
            .with_context(|| name.to_string())?;
        let again = LoadOptions::default().parse(&to_xml(&rfc)?)?;
        assert!(again == rfc, "{name} changed in an XML round trip");
    }
    Ok(())
}

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/xml2rfc");

/// Reference cache for an input
fn load_options(input: &str) -> LoadOptions {
    let stem = input.split('.').next().unwrap_or(input);
    LoadOptions {
        cache_dirs: vec![PathBuf::from(DIR).join("cache").join(stem)],
    }
}

/// Render an xml2rfc test input and compare it with xml2rfc's golden output
///
/// The input is rendered with the options xml2rfc's Makefile uses for that golden file, and the
/// result compared byte for byte, ignoring only what depends on the build environment: the
/// generator version, and the library version list that some goldens embed. "Today" is pinned
/// to the date the golden was generated, so expiry dates must match too. See
/// tests/xml2rfc/README.md.
fn run(input: &str, golden: &str, flags: Flags) -> anyhow::Result<()> {
    let expected = read_to_string(Path::new(DIR).join("valid").join(golden))?;
    let rfc = load_options(input).read(&Path::new(DIR).join("input").join(input))?;
    let options = HtmlOptions {
        // For .v2v3.xml inputs, the golden refers to the original v2 file
        source_name: Some(input.replace(".v2v3.xml", ".xml")),
        today: generation_date(&expected).unwrap_or_else(|| Date::new(2026, 10, 23)),
        source_dir: Some(Path::new(DIR).join("input")),
        ..flags.options()
    };
    assert_same(&options.render(rfc)?, &expected, golden)
}

/// The date a golden was generated: its Internet-Draft expiry date minus 185 days
fn generation_date(golden: &str) -> Option<Date> {
    let marker = "<dd class=\"expires\"><time datetime=\"";
    let start = golden.find(marker)? + marker.len();
    Some(Date::parse(golden.get(start..start + 10)?)?.add_days(-185))
}

fn assert_same(actual: &str, expected: &str, name: &str) -> anyhow::Result<()> {
    let (actual, expected) = (normalize(actual), normalize(expected));
    if actual == expected {
        return Ok(());
    }

    let line = actual
        .iter()
        .zip(&expected)
        .position(|(a, e)| a != e)
        .unwrap_or_else(|| actual.len().min(expected.len()));
    bail!(
        "{name} differs at line {}:\n  actual:   {:?}\n  expected: {:?}",
        line + 1,
        actual.get(line),
        expected.get(line)
    )
}

/// Drop the lines that depend on the generating environment
fn normalize(html: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_version_block = false;
    for line in html.split('\n') {
        if line.starts_with("<!-- Generator version information:") {
            in_version_block = true;
        }
        if in_version_block {
            in_version_block = line != "-->";
            continue;
        }
        if line.contains("name=\"generator\"") {
            continue;
        }
        out.push(line);
    }
    out
}
