use std::{
    io,
    path::Path,
    process::{Child, ExitStatus, Stdio},
};

use crate::{ActionError, git_command};

/// A background fetch. Dropping the handle cancels an unfinished fetch.
/// Cancellation or failure does not roll back refs already updated by Git.
pub struct Fetch(Child);

impl Fetch {
    /// Fetch all eligible remotes of a working-tree root without merging,
    /// pruning, recursing into submodules or replacing `FETCH_HEAD`.
    /// The caller must authorise network access, including configured helpers.
    /// Git output is discarded because it can contain credentials.
    pub fn start(root: &Path, confirmed: bool) -> Result<Self, ActionError> {
        if !confirmed {
            return Err(ActionError::ConfirmationRequired);
        }
        let mut command = git_command(root);
        command
            .args([
                "fetch",
                "--all",
                "--no-write-fetch-head",
                "--no-prune",
                "--no-recurse-submodules",
                "--no-auto-maintenance",
            ])
            .env("GIT_ASKPASS", "")
            .env_remove("SSH_ASKPASS")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(parent) = root.parent() {
            command.env("GIT_CEILING_DIRECTORIES", parent);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Detach SSH from the dashboard's controlling terminal and keep
            // transport helpers in a process group we can cancel together.
            // SAFETY: setsid is async-signal-safe and the closure takes no locks.
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() == -1 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        command
            .spawn()
            .map(Self)
            .map_err(|e| ActionError::Git(e.to_string()))
    }

    /// Return Git's exit status, or `None` while the fetch is running.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.0.try_wait()
    }
}

impl Drop for Fetch {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            #[cfg(unix)]
            // SAFETY: the unreaped child owns this process group via setsid.
            unsafe {
                libc::killpg(self.0.id() as libc::pid_t, libc::SIGTERM);
            }
            #[cfg(not(unix))]
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
