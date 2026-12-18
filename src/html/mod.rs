use std::path::PathBuf;

use crate::{
    prep::{Date, PrepError, PrepOptions, convert_v2v3},
    xml::{Node, model::Rfc},
};

mod dom;
mod postal;
mod postal_data;
mod tree;
mod writer;
mod xtree;

/// HTML output options, mirroring the xml2rfc command line options of the same names
///
/// Rendering runs xml2rfc's pipeline: its v2→v3 conversion (for documents without
/// `version="3"`), the preptool (for documents that aren't prepped yet), then the writer, which
/// builds an lxml-style element tree. That is converted to a DOM tree, which is serialized
/// exactly the way lxml/libxml2 does for xml2rfc.
#[derive(Clone, Debug)]
pub struct HtmlOptions {
    /// Link to `xml2rfc.css` instead of embedding it (`--external-css`)
    ///
    /// Unlike xml2rfc, this doesn't write the file (it's `data/xml2rfc.css`).
    pub external_css: bool,
    /// Link to `metadata.min.js` instead of embedding it (`--external-js`)
    ///
    /// This doesn't write the file either (`data/metadata.min.js`).
    pub external_js: bool,
    /// Format dates as "May 1, 2022" instead of "1 May 2022" (`--legacy-date-format`)
    pub legacy_date_format: bool,
    /// Include generator version information (`--no-inline-version` turns this off)
    pub inline_version: bool,
    /// Base URL for links to RFCs in the text (`--rfc-reference-base-url`)
    pub rfc_reference_base_url: String,
    /// Base URL for links to Internet-Drafts in the text (`--id-reference-base-url`)
    pub id_reference_base_url: String,
    /// Base URL for links to RFCs in the front matter and references (`--rfc-base-url`)
    pub rfc_base_url: String,
    /// Base URL for links to DOIs in the front matter and references (`--doi-base-url`)
    pub doi_base_url: String,
    /// Base URL for links to Internet-Drafts in the front matter and references
    pub id_base_url: String,
    /// Directory against which `src` attributes of artwork and source code resolve
    pub source_dir: Option<PathBuf>,
    /// File name of the source document, for the `rel="alternate"` link
    pub source_name: Option<String>,
    /// The date to treat as today, for undated documents and Internet-Draft expiry
    pub today: Date,
}

impl HtmlOptions {
    /// Render a document as HTML, as xml2rfc's v3 HTML writer does
    pub fn render(&self, rfc: Rfc) -> Result<String, HtmlError> {
        let (tree, root) = self.render_tree(rfc)?;
        Ok(tree.to_dom(root).to_html())
    }

    /// Render a document into the writer's element tree, as JSON
    ///
    /// The format is that of `tools/dump-xml2rfc.py`, to compare with xml2rfc's tree.
    pub fn render_tree_json(&self, rfc: Rfc) -> Result<String, HtmlError> {
        let (tree, root) = self.render_tree(rfc)?;
        Ok(tree.to_json(root))
    }

    fn render_tree(&self, mut rfc: Rfc) -> Result<(tree::Tree, tree::H), HtmlError> {
        let root: &dyn Node = &rfc;
        let prepped = root.attr("prepTime").is_some();
        if root.attr("version") != Some("3") {
            convert_v2v3(&mut rfc);
        }
        if !prepped {
            let slash = |s: &str| match s.ends_with('/') {
                true => s.to_owned(),
                false => format!("{s}/"),
            };
            let options = PrepOptions {
                today: self.today,
                legacy_date_format: self.legacy_date_format,
                rfc_base_url: self.rfc_base_url.clone(),
                id_base_url: self.id_base_url.clone(),
                doi_base_url: self.doi_base_url.clone(),
                rfc_reference_base_url: Some(slash(&self.rfc_reference_base_url)),
                id_reference_base_url: Some(slash(&self.id_reference_base_url)),
                source_dir: self.source_dir.clone(),
                ..Default::default()
            };
            options.prep(&mut rfc)?;
        }

        let x = xtree::XTree::new(&rfc);
        let mut w = writer::Writer::new(x, self, self.today);
        let root = w.x.root();
        let html = w.render(None, root).ok_or(HtmlError::Render)?;
        w.post_process(html);
        Ok((w.t, html))
    }
}

impl Default for HtmlOptions {
    fn default() -> Self {
        Self {
            external_css: false,
            external_js: false,
            legacy_date_format: false,
            inline_version: true,
            rfc_reference_base_url: "https://rfc-editor.org/rfc/".to_owned(),
            id_reference_base_url: "https://datatracker.ietf.org/doc/html/".to_owned(),
            rfc_base_url: "https://www.rfc-editor.org/rfc/".to_owned(),
            doi_base_url: "https://doi.org/".to_owned(),
            id_base_url: "https://datatracker.ietf.org/doc/html/".to_owned(),
            source_dir: None,
            source_name: None,
            today: Date::today(),
        }
    }
}

/// An error rendering a document as HTML
#[derive(Debug, thiserror::Error)]
pub enum HtmlError {
    #[error(transparent)]
    Prep(#[from] PrepError),
    #[error("failed to render the document")]
    Render,
}
