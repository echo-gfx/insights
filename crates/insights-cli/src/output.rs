use anyhow::{Result, ensure};
use clap::Args;
use insights_ingest::manifest::SessionBundle;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

#[derive(Args)]
pub struct Output {
    /// Write JSON to a file instead of stdout
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,
    // Existing scripts explicitly requested JSON before it became the only format.
    #[arg(long = "format", hide = true, value_parser = ["json"])]
    _format: Option<String>,
}

impl Output {
    pub fn check_input(&self, input: &Path) -> Result<()> {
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

    pub fn write(&self, data: &impl serde::Serialize) -> Result<()> {
        if let Some(file) = &self.output {
            let bytes = serde_json::to_vec_pretty(data)?;
            if file.try_exists()? && !file.is_file() {
                // Devices and named pipes must be written in place.
                std::fs::write(file, bytes)?;
            } else {
                insights_tools::cache::atomic_write_bytes(file, &bytes)?;
            }
        } else {
            let mut stdout = BufWriter::new(std::io::stdout().lock());
            serde_json::to_writer_pretty(&mut stdout, data)?;
            writeln!(stdout)?;
            stdout.flush()?;
        }
        Ok(())
    }
}
