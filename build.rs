use std::{fs, path::Path};

fn git(args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn commit() -> String {
    println!("cargo:rerun-if-env-changed=FFT_COMMIT");
    if let Ok(commit) = std::env::var("FFT_COMMIT")
        && !commit.trim().is_empty()
    {
        return commit.trim().to_owned();
    }
    // Source archives may be unpacked inside an unrelated checkout.
    if !Path::new(".git").exists() {
        return "unknown".into();
    }
    // The per-worktree reflog tracks commits even when the branch ref is packed.
    // Never watch a missing file. Cargo would rebuild on every invocation.
    let watch = |name: &str| {
        if let Some(path) = git(&["rev-parse", "--git-path", name])
            && Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
            return true;
        }
        false
    };
    watch("HEAD");
    if !watch("logs/HEAD")
        && let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"])
        && !watch(&branch)
    {
        // With reflogs disabled the next commit creates a loose ref.
        watch("packed-refs");
        if let Some(path) = git(&["rev-parse", "--git-path", &branch])
            && let Some(parent) = Path::new(&path).ancestors().find(|p| p.is_dir())
        {
            println!("cargo:rerun-if-changed={}", parent.display());
        }
    }
    git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".into())
}

fn main() {
    println!("cargo:rustc-env=FFT_COMMIT={}", commit());
    println!("cargo::rustc-check-cfg=cfg(embed_frontend)");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("PROFILE").unwrap() == "release" {
        println!("cargo:rerun-if-changed=frontend/dist");
        let help = "missing frontend build, run npm --prefix frontend ci and npm --prefix frontend run build";
        let dist = Path::new("frontend/dist");
        let html = fs::read_to_string(dist.join("index.html")).expect(help);
        // Check the module emitted by Vite. An image or stylesheet alone
        // cannot mount the React app, even if every referenced file exists.
        let has_entry = html.split(['<', '>']).any(|tag| {
            tag.starts_with("script ") && tag.contains("src=\"/assets/") && tag.contains(".js\"")
        });
        assert!(has_entry, "{help} (missing JavaScript entry)");
        for path in html.split('"').filter(|s| s.starts_with("/assets/")) {
            let file = dist.join(&path[1..]);
            assert!(file.is_file(), "{help} (missing {path})");
            if path.ends_with(".js") {
                assert!(
                    file.metadata().expect(help).len() > 0,
                    "{help} (empty {path})"
                );
            }
        }
        println!("cargo:rustc-cfg=embed_frontend");
    }
}
