use anyhow::Result;
use clap::{Args, ValueEnum};
use std::{fs, path::PathBuf};

use crate::report;

#[derive(Clone, Copy, ValueEnum, PartialEq)]
pub enum Format {
    Markdown,
    Json,
    Html,
}

#[derive(Args)]
pub struct Output {
    #[arg(long, default_value = "markdown")]
    pub format: Format,
    #[arg(long, short)]
    output: Option<PathBuf>,
}

impl Output {
    pub fn write(
        &self,
        data: &impl serde::Serialize,
        markdown: impl FnOnce() -> String,
    ) -> Result<()> {
        let text = match self.format {
            Format::Json => serde_json::to_string_pretty(data)?,
            Format::Markdown => markdown(),
            Format::Html => report::page(
                "Echo Insights",
                &format!("<pre>{}</pre>", report::escape(&markdown())),
            ),
        };
        self.emit(&text)
    }

    pub fn emit(&self, text: &str) -> Result<()> {
        if let Some(file) = &self.output {
            fs::write(file, text)?;
        } else {
            println!("{text}");
        }
        Ok(())
    }
}
