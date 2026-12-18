use std::{
    fs::{read_to_string, write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, anyhow};
use clap::{Args, Parser, Subcommand};
use rfc_tools::{
    Date, HtmlOptions, LoadOptions, MarkdownOptions, PrepOptions, convert_v2v3, model::Rfc, to_xml,
};

fn main() -> ExitCode {
    match Cli::parse().run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Tools for writing RFCs and Internet-Drafts: a port of kramdown-rfc and xml2rfc
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

impl Cli {
    fn run(self) -> anyhow::Result<()> {
        let (output, text) = match self.command {
            Command::Xml {
                io,
                markdown,
                today,
            } => {
                let rfc = markdown.read(&io.input, today.date())?;
                (io.output, to_xml(&rfc)?)
            }
            Command::Check { input, load } => {
                load.read(&input)?;
                (None, format!("{}: ok\n", input.display()))
            }
            Command::Html {
                io,
                load,
                markdown,
                html,
                today,
                tree,
            } => {
                let today = today.date();
                let rfc = match io.input.extension().is_some_and(|e| e == "md") {
                    true => markdown.read(&io.input, today)?,
                    false => load.read(&io.input)?,
                };

                let options = html.options(&io.input, today);
                let text = match tree {
                    true => options.render_tree_json(rfc),
                    false => options.render(rfc),
                };
                let text = text.with_context(|| io.input.display().to_string())?;
                (io.output, text)
            }
            Command::V2v3 { io, load } => {
                let mut rfc = load.read(&io.input)?;
                convert_v2v3(&mut rfc);
                (io.output, to_xml(&rfc)?)
            }
            Command::Prep {
                io,
                load,
                today,
                legacy_date_format,
            } => {
                let mut rfc = load.read(&io.input)?;
                convert_v2v3(&mut rfc);
                let options = PrepOptions {
                    source_dir: io.input.parent().map(Path::to_path_buf),
                    legacy_date_format,
                    today: today.date(),
                    ..PrepOptions::default()
                };
                options
                    .prep(&mut rfc)
                    .with_context(|| io.input.display().to_string())?;
                (io.output, to_xml(&rfc)?)
            }
        };

        write_output(output.as_deref(), &text)
    }
}

#[derive(Subcommand)]
enum Command {
    /// Convert kramdown-rfc Markdown to RFCXML
    Xml {
        #[command(flatten)]
        io: InputOutput,
        #[command(flatten)]
        markdown: MarkdownArgs,
        #[command(flatten)]
        today: Today,
    },
    /// Load an RFCXML document and report whether it parses
    ///
    /// Entities, includes and references are resolved from cache directories.
    Check {
        /// The RFCXML document
        input: PathBuf,
        #[command(flatten)]
        load: LoadArgs,
    },
    /// Render an RFCXML document as HTML, like xml2rfc's v3 HTML writer
    ///
    /// kramdown-rfc Markdown (a file ending in `.md`) is converted to RFCXML first.
    Html {
        #[command(flatten)]
        io: InputOutput,
        #[command(flatten)]
        load: LoadArgs,
        #[command(flatten)]
        markdown: MarkdownArgs,
        #[command(flatten)]
        html: HtmlArgs,
        #[command(flatten)]
        today: Today,
        /// Print the HTML writer's element tree as JSON instead
        ///
        /// This is for debugging: compare with tools/dump-xml2rfc.py.
        #[arg(long)]
        tree: bool,
    },
    /// Print the document after xml2rfc's v2→v3 conversion (for debugging)
    V2v3 {
        #[command(flatten)]
        io: InputOutput,
        #[command(flatten)]
        load: LoadArgs,
    },
    /// Print the document as xml2rfc's preptool leaves it for the HTML writer (for debugging)
    Prep {
        #[command(flatten)]
        io: InputOutput,
        #[command(flatten)]
        load: LoadArgs,
        #[command(flatten)]
        today: Today,
        /// Format dates as "May 1, 2022" instead of "1 May 2022"
        #[arg(long)]
        legacy_date_format: bool,
    },
}

#[derive(Args)]
struct InputOutput {
    /// The input document
    input: PathBuf,
    /// Write to this file instead of standard output
    #[arg(short, long)]
    output: Option<PathBuf>,
}

/// Options for reading kramdown-rfc Markdown
#[derive(Args)]
struct MarkdownArgs {
    /// Directory with bibxml references (`reference.RFC.2119.xml`, ...)
    ///
    /// Like kramdown-rfc's KRAMDOWN_REFCACHEDIR.
    #[arg(long, value_name = "DIR")]
    refcache: Option<PathBuf>,
}

impl MarkdownArgs {
    /// Read and convert a Markdown document, with errors that point into it
    fn read(self, input: &Path, today: Date) -> anyhow::Result<Rfc> {
        let source =
            read_to_string(input).with_context(|| format!("failed to read {}", input.display()))?;
        let options = MarkdownOptions {
            refcache: self.refcache,
            today,
        };
        options
            .parse(&source)
            .map_err(|e| anyhow!(e.render(&input.display().to_string(), &source)))
    }
}

#[derive(Args)]
struct Today {
    /// Treat this date (YYYY-MM-DD) as today
    #[arg(long, value_name = "DATE", value_parser = parse_date)]
    date: Option<Date>,
}

impl Today {
    fn date(&self) -> Date {
        self.date.unwrap_or_else(Date::today)
    }
}

fn parse_date(s: &str) -> Result<Date, String> {
    Date::parse(s).ok_or_else(|| format!("expected YYYY-MM-DD, not {s:?}"))
}

/// Options for loading RFCXML
#[derive(Args)]
struct LoadArgs {
    /// Directory with cached references and other external resources (repeatable)
    #[arg(long = "cache", value_name = "DIR")]
    cache_dirs: Vec<PathBuf>,
}

impl LoadArgs {
    /// Read an RFCXML document, with errors that point into it
    fn read(self, input: &Path) -> anyhow::Result<Rfc> {
        let source =
            read_to_string(input).with_context(|| format!("failed to read {}", input.display()))?;
        let options = LoadOptions {
            cache_dirs: self.cache_dirs,
        };
        options
            .read_source(&source, input)
            .map_err(|e| anyhow!(e.render(&input.display().to_string(), &source)))
    }
}

/// Options for the HTML writer, as for xml2rfc
#[derive(Args)]
struct HtmlArgs {
    /// Link to xml2rfc.css instead of embedding it
    #[arg(long)]
    external_css: bool,
    /// Link to metadata.min.js instead of embedding it
    #[arg(long)]
    external_js: bool,
    /// Format dates as "May 1, 2022" instead of "1 May 2022"
    #[arg(long)]
    legacy_date_format: bool,
    /// Leave out generator version information
    #[arg(long)]
    no_inline_version: bool,
    /// Base URL for links to RFCs in the text
    #[arg(long, value_name = "URL")]
    rfc_reference_base_url: Option<String>,
    /// Base URL for links to Internet-Drafts in the text
    #[arg(long, value_name = "URL")]
    id_reference_base_url: Option<String>,
    /// Base URL for links to RFCs in the front matter and references
    #[arg(long, value_name = "URL")]
    rfc_base_url: Option<String>,
    /// Base URL for links to DOIs
    #[arg(long, value_name = "URL")]
    doi_base_url: Option<String>,
    /// Base URL for links to Internet-Drafts in the front matter and references
    #[arg(long, value_name = "URL")]
    id_base_url: Option<String>,
    /// File name of the source document, for the `rel="alternate"` link
    ///
    /// Defaults to the input's file name.
    #[arg(long, value_name = "NAME")]
    source_name: Option<String>,
}

impl HtmlArgs {
    fn options(self, input: &Path, today: Date) -> HtmlOptions {
        let defaults = HtmlOptions::default();
        HtmlOptions {
            external_css: self.external_css,
            external_js: self.external_js,
            legacy_date_format: self.legacy_date_format,
            inline_version: !self.no_inline_version,
            rfc_reference_base_url: self
                .rfc_reference_base_url
                .unwrap_or(defaults.rfc_reference_base_url),
            id_reference_base_url: self
                .id_reference_base_url
                .unwrap_or(defaults.id_reference_base_url),
            rfc_base_url: self.rfc_base_url.unwrap_or(defaults.rfc_base_url),
            doi_base_url: self.doi_base_url.unwrap_or(defaults.doi_base_url),
            id_base_url: self.id_base_url.unwrap_or(defaults.id_base_url),
            source_dir: input.parent().map(Path::to_path_buf),
            source_name: self
                .source_name
                .or_else(|| input.file_name().map(|n| n.to_string_lossy().into_owned())),
            today,
        }
    }
}

fn write_output(path: Option<&Path>, text: &str) -> anyhow::Result<()> {
    let Some(path) = path else {
        print!("{text}");
        return Ok(());
    };
    write(path, text).with_context(|| format!("failed to write {}", path.display()))
}
