use std::fs;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(embed_frontend)");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("PROFILE").unwrap() == "release" {
        println!("cargo:rerun-if-changed=frontend/dist");
        let help = "missing frontend build, run npm --prefix frontend ci and npm --prefix frontend run build";
        let html = fs::read_to_string("frontend/dist/index.html").expect(help);
        assert!(html.contains("src=\"/assets/"), "{help}");
        for path in html.split('"').filter(|s| s.starts_with("/assets/")) {
            assert!(
                std::path::Path::new("frontend/dist")
                    .join(&path[1..])
                    .is_file(),
                "{help} (missing {path})"
            );
        }
        println!("cargo:rustc-cfg=embed_frontend");
    }
}
