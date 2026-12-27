use anyhow::{Result, ensure};
use clap::{Args, ValueEnum};
use insights_ingest::manifest::SessionBundle;
use std::path::{Path, PathBuf};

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
    pub(crate) output: Option<PathBuf>,
}

impl Output {
    pub(crate) fn check_input(&self, input: &Path) -> Result<()> {
        if let Some(file) = &self.output {
            ensure!(
                file != input
                    && !(file.is_file()
                        && input.is_file()
                        && same_file::is_same_file(file, input)?),
                "output would overwrite input '{}'",
                input.display()
            );
        }
        Ok(())
    }

    pub fn check_bundle(&self, bundle: &SessionBundle) -> Result<()> {
        if let Some(path) = &bundle.manifest_path {
            self.check_input(path)?;
        }
        self.check_input(&bundle.primary.path)?;
        for asset in &bundle.linked_assets {
            self.check_input(&asset.path)?;
        }
        Ok(())
    }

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
            if file.try_exists()? && !file.is_file() {
                // Devices and named pipes must be written in place.
                std::fs::write(file, text)?;
            } else {
                insights_tools::cache::atomic_write_bytes(file, text.as_bytes())?;
            }
        } else {
            println!("{text}");
        }
        Ok(())
    }
}
