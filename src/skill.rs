use std::{
    fs,
    io::{self, Write},
    path::Path,
};

use sha2::{Digest, Sha256};

use super::CliError;

#[derive(clap::Subcommand)]
pub enum Action {
    /// Install or update the shortcut in ~/.agents/skills/fft
    Install,
    /// Print the full guide and its references from this executable
    Show,
    /// Remove the shortcut if it is still unmodified
    Remove,
}

const GUIDE: &str = include_str!("../skills/fft/SKILL.md");

pub fn run(action: Action) -> Result<(), CliError> {
    let mut out = io::stdout().lock();
    if matches!(action, Action::Show) {
        write!(
            out,
            "{GUIDE}\n## references/source.md\n\n{}\n## references/maintenance.md\n\n{}",
            include_str!("../skills/fft/references/source.md"),
            include_str!("../skills/fft/references/maintenance.md"),
        )?;
        return Ok(());
    }

    let home = dirs::home_dir()
        .filter(|p| p.is_absolute())
        .ok_or_else(|| CliError::Message("skill: set HOME to an absolute directory".into()))?;
    let skills = home.join(".agents/skills");
    let dir = skills.join("fft");
    let status = manage(&skills, matches!(action, Action::Install))
        .map_err(|e| CliError::Message(format!("skill: {}: {e}", dir.display())))?;
    writeln!(out, "{status}: {}", dir.join("SKILL.md").display())?;
    Ok(())
}

// Cover the whole body, including discovery metadata, so a new release can
// update an older shortcut without mistaking an edited file for its own.
fn managed(body: &str) -> String {
    let digest: String = Sha256::digest(body.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{body}\n<!-- fft skill install sha256:{digest} -->\n")
}

fn stub(guide: &str) -> io::Result<String> {
    let normalized = guide.replace("\r\n", "\n");
    let (metadata, _) = normalized
        .split_once("\n---\n")
        .ok_or_else(|| io::Error::other("missing embedded skill metadata"))?;
    Ok(managed(&format!(
        "{metadata}\n---\n\n\
         <!-- Managed by `fft skill install`. Remove with `fft skill remove`. Editing this file prevents both updates and removal by fft. -->\n\n\
         Run `fft skill show` and follow the guide it prints, including the references appended below it.\n\
         If the command is unavailable, ask the user to install or upgrade fft and put it on the agent's PATH, then retry.\n"
    )))
}

fn manage(skills: &Path, install: bool) -> io::Result<&'static str> {
    // Serialize fft invocations on a stable directory. The shortcut and its
    // immediate parent can both disappear during removal.
    if install {
        fs::create_dir_all(skills)?;
    }
    let mut options = fs::File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_DIRECTORY);
    }
    let parent = match options.read(true).open(skills) {
        Err(e) if !install && e.kind() == io::ErrorKind::NotFound => return Ok("Already absent"),
        result => result?,
    };
    parent.lock()?;

    let dir = skills.join("fft");
    let path = dir.join("SKILL.md");
    let conflict = |reason: &str| {
        let advice = if install {
            "Move it aside, then run fft skill install again."
        } else {
            "Delete it by hand if you no longer need it."
        };
        io::Error::other(format!("{reason}. {advice}"))
    };
    if let Ok(meta) = dir.symlink_metadata()
        && !meta.is_dir()
    {
        return Err(conflict(
            "The skill directory is a symbolic link or not a directory",
        ));
    }
    let current = stub(GUIDE)?;
    let exists = match path.symlink_metadata() {
        Ok(meta) => {
            if !meta.is_file() {
                return Err(conflict(
                    "SKILL.md is a symbolic link or not a regular file",
                ));
            }
            let manual = || {
                conflict(
                    "SKILL.md has no recognizable fft shortcut marker (possible manual installation)",
                )
            };
            if meta.len() > 8192 {
                return Err(manual());
            }
            let contents = fs::read(&path)?;
            let text = std::str::from_utf8(&contents).map_err(|_| manual())?;
            let (body, _) = text
                .rsplit_once("\n<!-- fft skill install sha256:")
                .ok_or_else(manual)?;
            if managed(body) != text {
                return Err(conflict("SKILL.md was edited after fft skill install"));
            }
            if install && text == current {
                return Ok("Already installed");
            }
            true
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };

    if !install {
        if !exists {
            return Ok("Already absent");
        }
        fs::remove_file(path)?;
        // Only remove an empty directory. Other skill files belong to the user.
        let _ = fs::remove_dir(dir);
        return Ok("Removed");
    }

    fs::create_dir_all(&dir)?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Like other regular files, respect the user's umask.
        builder.permissions(fs::Permissions::from_mode(0o644));
    }
    let mut file = builder.tempfile_in(dir)?;
    file.write_all(current.as_bytes())?;
    if exists {
        file.persist(path)?;
        Ok("Updated")
    } else {
        file.persist_noclobber(path)?;
        Ok("Installed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkout_line_endings_do_not_change_the_shortcut() {
        let lf = GUIDE.replace("\r\n", "\n");
        let crlf = lf.replace('\n', "\r\n");
        assert_eq!(stub(&lf).unwrap(), stub(&crlf).unwrap());
    }

    #[test]
    fn simultaneous_installs_and_removals_are_idempotent() {
        let home = tempfile::tempdir().unwrap();
        for install in [true, false] {
            let start = std::sync::Barrier::new(8);
            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| {
                        start.wait();
                        manage(home.path(), install).unwrap();
                    });
                }
            });
            assert_eq!(home.path().join("fft/SKILL.md").is_file(), install);
        }
    }

    #[test]
    fn updates_an_unedited_older_stub() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("fft/SKILL.md");
        fs::create_dir(home.path().join("fft")).unwrap();
        fs::write(&path, managed("Earlier instructions")).unwrap();
        manage(home.path(), true).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), stub(GUIDE).unwrap());
    }
}
