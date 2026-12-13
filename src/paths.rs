use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathPolicy {
    Filesystem,
    Workspace,
    ProjectRelative,
    LaunchDirectory,
}

#[derive(Debug)]
pub(crate) enum PathEnvironment {
    Windows,
    Unix,
    Wsl { windows_mounts: Vec<PathBuf> },
}

impl PathEnvironment {
    pub(crate) fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if is_wsl() {
            let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
            Self::Wsl {
                windows_mounts: windows_mounts(&mountinfo),
            }
        } else {
            Self::Unix
        }
    }

    pub(crate) fn resolve(&self, path: &str, cwd: &Path, policy: PathPolicy) -> Result<String> {
        self.resolve_with(path, cwd, policy, wsl_path)
    }

    pub(crate) fn resolve_with(
        &self,
        path: &str,
        cwd: &Path,
        policy: PathPolicy,
        translate: impl FnOnce(&Path) -> Result<String>,
    ) -> Result<String> {
        if matches!(policy, PathPolicy::LaunchDirectory) && path.contains("${") {
            return Ok(path.into());
        }
        let windows = is_windows(path);
        if windows && is_wsl_share(path) {
            bail!("Linux filesystem projects are unsupported; use a Windows drive");
        }
        if !windows && has_drive_prefix(path) {
            bail!(
                "Use an absolute drive path such as C:/project, rather than a drive-relative path"
            );
        }
        if matches!(policy, PathPolicy::ProjectRelative) {
            if windows {
                bail!("Expected a path relative to the Eclipse project");
            }
            return Ok(path.replace('\\', "/"));
        }
        if windows {
            return Ok(path.replace('/', "\\"));
        }

        if !matches!(policy, PathPolicy::Filesystem) {
            let mounted_input = matches!(self, Self::Wsl { windows_mounts } if path.starts_with('/')
                && windows_mounts.iter().any(|mount| Path::new(path).starts_with(mount)));
            if !mounted_input {
                return Ok(path.replace('\\', "/"));
            }
        }

        match self {
            Self::Windows => {
                let windows_error = "Use an absolute Windows drive or UNC path, or run the native WSL CLI for mounted paths";
                if path.starts_with(['/', '\\']) {
                    bail!(windows_error);
                }
                let absolute = cwd.join(path);
                let text = absolute.to_str().context("Path is not valid Unicode")?;
                if !is_windows(text) {
                    bail!(windows_error);
                }
                if is_wsl_share(text) {
                    bail!("Linux filesystem projects are unsupported; use a Windows drive");
                }
                Ok(text.replace('/', "\\"))
            }
            Self::Wsl { .. } => {
                let absolute = if path.starts_with('/') {
                    PathBuf::from(path)
                } else {
                    cwd.join(path.replace('\\', "/"))
                };
                let translated = translate(&absolute)?;
                if !is_windows(&translated) || is_wsl_share(&translated) {
                    bail!(
                        "Linux filesystem projects are unsupported; use a Windows drive such as /mnt/c"
                    );
                }
                Ok(translated.replace('/', "\\"))
            }
            Self::Unix => bail!(
                "Eclipse filesystem paths must be Windows absolute paths, or paths on Windows drives under WSL"
            ),
        }
    }
}

fn has_drive_prefix(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
}

pub fn is_windows(path: &str) -> bool {
    (has_drive_prefix(path) && matches!(path.as_bytes().get(2), Some(b'\\' | b'/')))
        || path.starts_with("\\\\")
        || path.starts_with("//")
}

fn is_wsl_share(path: &str) -> bool {
    let path = path.replace('/', "\\");
    let path = path.to_ascii_lowercase();
    let host = path
        .strip_prefix(r"\\?\unc\")
        .or_else(|| path.strip_prefix(r"\\"))
        .and_then(|path| path.split('\\').next());
    matches!(host, Some("wsl$" | "wsl.localhost"))
}

fn wsl_path(path: &Path) -> Result<String> {
    let output = std::process::Command::new("wslpath")
        .arg("-w")
        .arg(path)
        .output()
        .context("Cannot execute wslpath (required for WSL path conversion)")?;
    if !output.status.success() {
        bail!("wslpath could not convert the supplied path");
    }
    Ok(String::from_utf8(output.stdout)?
        .trim_end_matches(['\r', '\n'])
        .to_owned())
}

// WSL 1 records Windows mounts as drvfs. WSL 2 exposes the same mounts via 9p.
fn windows_mounts(mountinfo: &str) -> Vec<PathBuf> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let (mount, filesystem) = line.split_once(" - ")?;
            let is_windows = filesystem.starts_with("drvfs ")
                || (filesystem.starts_with("9p ") && filesystem.contains("aname=drvfs"));
            if !is_windows {
                return None;
            }
            let point = mount.split_whitespace().nth(4)?;
            Some(PathBuf::from(
                point
                    .replace(r"\040", " ")
                    .replace(r"\011", "\t")
                    .replace(r"\012", "\n")
                    .replace(r"\134", "\\"),
            ))
        })
        .collect()
}

pub fn is_wsl() -> bool {
    std::env::var_os("WSL_DISTRO_NAME").is_some()
        || std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .is_ok_and(|s| s.to_lowercase().contains("microsoft"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mountinfo_recognizes_drvfs_and_custom_windows_mounts() {
        let mountinfo = concat!(
            "10 1 0:1 / /mnt/c rw,relatime - drvfs C:\\134 rw\n",
            "11 1 0:2 / /Windows\\040Drives/é rw - 9p Z:\\134 rw,aname=drvfs;path=Z:\\134\n",
            "12 1 0:3 / /home rw - ext4 /dev/sdc rw\n",
            "13 1 0:4 / /other rw - 9p other rw,aname=other\n",
        );
        assert_eq!(
            windows_mounts(mountinfo),
            [PathBuf::from("/mnt/c"), PathBuf::from("/Windows Drives/é")]
        );
    }

    #[test]
    fn linux_shares_are_rejected_without_excluding_other_unc_hosts() {
        let resolve =
            |value| PathEnvironment::Unix.resolve(value, Path::new("."), PathPolicy::Filesystem);
        for linux in [
            r"\\wsl.localhost\Ubuntu\home\app",
            "//WSL$/Ubuntu/home/app",
            r"\\?\UNC\wsl.localhost\Ubuntu\home\app",
        ] {
            assert!(resolve(linux).is_err());
        }
        assert_eq!(
            resolve("//wsl-lab/partage/é space").unwrap(),
            r"\\wsl-lab\partage\é space"
        );
        assert!(resolve(r"F:relative").is_err());
    }
}
