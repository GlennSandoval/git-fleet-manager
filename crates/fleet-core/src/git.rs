use std::io::{self, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub(crate) fn output(command: &mut Command, operation: &str) -> io::Result<Vec<u8>> {
     output_with_status(command, operation, |exit| exit.success())
 }
 
 pub(crate) fn output_with_status(
     command: &mut Command,
     operation: &str,
     accepted: impl FnOnce(std::process::ExitStatus) -> bool,
 ) -> io::Result<Vec<u8>> {
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.take(64 * 1024).read_to_end(&mut bytes).map(|_| bytes)
    });
    let mut output = Vec::new();
    let read = child.stdout.take().unwrap().take(16 * 1024 * 1024 + 1).read_to_end(&mut output);
    if read.is_err() || output.len() > 16 * 1024 * 1024 { let _ = child.kill(); }
    let exit = child.wait()?;
    let stderr = reader.join().map_err(|_| io::Error::other("Git stderr reader failed"))??;
    read?;
    if output.len() > 16 * 1024 * 1024 { return Err(io::Error::other(format!("Git {operation} output exceeds the size limit"))); }
     if !accepted(exit) {
        return Err(io::Error::other(format!("git {operation} failed ({exit}): {}", String::from_utf8_lossy(&stderr).trim())));
    }
    Ok(output)
}

pub(crate) fn path_from_bytes(bytes: &[u8]) -> io::Result<PathBuf> {
    #[cfg(unix)]
    { use std::os::unix::ffi::OsStringExt; Ok(PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec()))) }
    #[cfg(not(unix))]
    { String::from_utf8(bytes.to_vec()).map(PathBuf::from).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)) }
}
