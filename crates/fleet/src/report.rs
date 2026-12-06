use std::io::Write;
use std::path::Path;

use clap::{Args, ValueEnum};
use fleetd::report;

#[derive(Args)]
pub struct ReportArgs {
    /// Start of the report window, as an RFC 3339 timestamp or a duration such as 7d.
    #[arg(long)]
    since: String,
    #[arg(long, value_enum, default_value = "markdown")]
    format: Format,
}

#[derive(Clone, ValueEnum)]
enum Format {
    #[value(alias = "md")]
    Markdown,
    Json,
}

pub fn run(
    args: ReportArgs,
    root: &Path,
    now: u64,
    mut out: impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let report = report::build(root, report::Window::parse(&args.since, now)?)?;
    match args.format {
        Format::Markdown => out.write_all(report::markdown(&report).as_bytes())?,
        Format::Json => report::json(&report, out)?,
    }
    Ok(())
}
