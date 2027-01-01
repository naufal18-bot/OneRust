use std::process::Command;

fn pkg_config(args: &[&str]) -> Vec<String> {
    let out = Command::new("pkg-config")
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("pkg-config {:?} failed: {e}", args));
    assert!(
        out.status.success(),
        "pkg-config {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(|s| s.to_string())
        .collect()
}

fn main() {
    println!("cargo:rerun-if-changed=src/ui.c");

    let mut build = cc::Build::new();
    build.file("src/ui.c");

    for pkg in ["gtk+-3.0", "x11"] {
        for flag in pkg_config(&["--cflags", pkg]) {
            build.flag(&flag);
        }
    }
    build.compile("onerust_launcher_ui");

    for pkg in ["gtk+-3.0", "x11"] {
        for token in pkg_config(&["--libs", pkg]) {
            if let Some(lib) = token.strip_prefix("-l") {
                println!("cargo:rustc-link-lib={lib}");
            } else if let Some(dir) = token.strip_prefix("-L") {
                println!("cargo:rustc-link-search=native={dir}");
            }
        }
    }
}
