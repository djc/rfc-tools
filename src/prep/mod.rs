mod boilerplate;
mod number;
mod preptool;
mod pretty;
mod tags;
mod toc;
pub(crate) mod util;
pub(crate) mod v2v3;
pub(crate) mod xref;
pub use preptool::{PrepError, PrepOptions};
pub use util::Date;
pub use v2v3::convert_v2v3;

/// The version of xml2rfc whose behavior this follows
const XML2RFC_VERSION: &str = "3.35.0";
