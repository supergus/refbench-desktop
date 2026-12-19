//! Open local report files and reveal their folder. No network calls.

use std::path::Path;

use crate::oauth;

#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::process::Command;

pub fn open_path(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("{} does not exist", path.display()));
    }
    launch(&path.to_string_lossy())
}

pub fn reveal_path(path: &Path) -> Result<(), String> {
    let target = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(path)
            .to_path_buf()
    };
    if !target.exists() {
        return Err(format!("{} does not exist", target.display()));
    }
    #[cfg(target_os = "macos")]
    {
        let status = Command::new("open")
            .arg("-R")
            .arg(path)
            .status()
            .map_err(|err| err.to_string())?;
        if status.success() {
            return Ok(());
        }
    }
    #[cfg(target_os = "windows")]
    {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(path);
        let status = Command::new("explorer")
            .arg(arg)
            .status()
            .map_err(|err| err.to_string())?;
        if status.success() {
            return Ok(());
        }
    }
    launch(&target.to_string_lossy())
}

fn launch(target: &str) -> Result<(), String> {
    oauth::open_browser(target);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn open_path_rejects_missing_files() {
        let err = open_path(&PathBuf::from("/tmp/refbench-missing-report-xyz.txt")).unwrap_err();
        assert!(err.contains("does not exist"));
    }
}
