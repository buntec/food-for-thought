use std::{fs, path::Path};

fn main() {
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
