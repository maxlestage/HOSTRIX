//! The files taken away: all a database held, a volume.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use hostrix_sdk::Client;
use hostrix_sdk::models::{Download, Volumes};

use crate::{Done, Failure, Out, table};

/// Refuses to write over a file, before anything is asked.
pub fn free(to: Option<&Path>) -> Done {
    match to.filter(|to| to.exists()) {
        Some(to) => {
            let there = format!("{} is there already: nothing is replaced", to.display());
            Err(Failure::usage(there))
        }
        None => Ok(()),
    }
}

/// Writes the file of an address, which nobody else of this computer reads.
pub async fn take(
    hostrix: &Client,
    out: &Out,
    of: &str,
    file: &Download,
    to: Option<PathBuf>,
) -> Done {
    // Its name comes from the server: never a path.
    let own = file.name.replace(['/', '\\'], "-");
    let to = to.unwrap_or_else(|| own.into());
    let cannot = |e: std::io::Error| Failure::usage(format!("{}: {e}", to.display()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut written = options.open(&to).map_err(cannot)?;
    let took = hostrix.download(file, |part| written.write_all(part));
    let took = match took.await {
        Ok(size) => written.sync_all().map(|()| size).map_err(cannot),
        Err(error) => Err(error.into()),
    };
    let size = match took {
        Ok(size) => size,
        Err(error) => {
            // Half of it would be taken for all of it.
            let _ = std::fs::remove_file(&to);
            return Err(error);
        }
    };
    let done = serde_json::json!({ "file": to, "bytes": size });
    out.show(&done, |_| {
        format!("{of}: all it holds is in {} ({size} bytes)\n", to.display())
    })
}

/// What is done with the volumes of an application.
#[derive(Debug, clap::Subcommand)]
pub enum VolumeAction {
    /// Takes away all that one holds, in one file (`.tar.gz`).
    Take {
        /// Its name.
        name: String,
        /// The file to write; `APP-NAME.tar.gz`, here.
        #[arg(long, value_name = "FILE")]
        to: Option<PathBuf>,
    },
}

/// The volumes of an application, or one of them taken away.
pub async fn volumes(hostrix: &Client, out: &Out, app: &str, action: Option<VolumeAction>) -> Done {
    if let Some(VolumeAction::Take { name, to }) = action {
        free(to.as_deref())?;
        let file = hostrix.take_volume(app, &name).await?;
        return take(hostrix, out, &name, &file, to).await;
    }
    out.show(&hostrix.volumes(app).await?, |all: &Volumes| {
        let mib = |bytes: u64| format!("{}", bytes.div_ceil(1 << 20));
        let row = |one: &hostrix_sdk::models::Volume| {
            let path = one.path.clone().unwrap_or_else(|| "-".into());
            vec![
                one.name.clone(),
                mib(one.bytes),
                one.files.to_string(),
                path,
            ]
        };
        let rows: Vec<Vec<String>> = all.volumes.iter().map(row).collect();
        let quota = &all.quota;
        format!(
            "{}{} MiB of {} MiB\n",
            table(&["NAME", "MIB", "FILES", "MOUNTED AT"], &rows),
            mib(quota.used),
            mib(quota.quota)
        )
    })
}
