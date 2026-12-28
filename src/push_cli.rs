//! CLI subcommand `qrcardapio push generate-key --output <path>`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use clap::Subcommand;

use qrcardapio::infrastructure::web_push::keygen::generate_vapid_keypair;

#[derive(Debug, Subcommand)]
pub enum PushCommands {
    /// Generate a new P-256 PKCS#8 DER VAPID private key file (mode 0600, refuses overwrite)
    GenerateKey {
        #[arg(long)]
        output: PathBuf,
    },
}

pub fn run(action: PushCommands) -> Result<(), Box<dyn std::error::Error>> {
    match action {
        PushCommands::GenerateKey { output } => {
            let public_key = write_new_key_file(&output)?;
            println!("path={}", output.display());
            println!("public_key={public_key}");
        }
    }
    Ok(())
}

pub(crate) fn write_new_key_file(path: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let (der, public_key) = generate_vapid_keypair()?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    let write_res = file.write_all(&der).and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(path);
        return Err(Box::new(err));
    }
    Ok(public_key)
}
