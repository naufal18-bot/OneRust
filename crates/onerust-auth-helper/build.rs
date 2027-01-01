use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src/webview.c");

    let pkg = ["webkit2gtk-4.1", "webkit2gtk-4.0"]
        .into_iter()
        .find(|name| {
            Command::new("pkg-config")
                .args(["--exists", name])
                .status()
                .is_ok_and(|s| s.success())
        })
        .expect("neither webkit2gtk-4.1 nor webkit2gtk-4.0 development package found via pkg-config");

    let cflags_out = Command::new("pkg-config")
        .args(["--cflags", pkg, "gtk+-3.0"])
        .output()
        .expect("pkg-config --cflags failed");
    assert!(cflags_out.status.success(), "pkg-config --cflags failed");

    let libs_out = Command::new("pkg-config")
        .args(["--libs", pkg, "gtk+-3.0"])
        .output()
        .expect("pkg-config --libs failed");
    assert!(libs_out.status.success(), "pkg-config --libs failed");

    let mut build = cc::Build::new();
    build.file("src/webview.c");
    for flag in String::from_utf8_lossy(&cflags_out.stdout).split_whitespace() {
        build.flag(flag);
    }
    build.compile("onerust_auth_webview");

    for token in String::from_utf8_lossy(&libs_out.stdout).split_whitespace() {
        if let Some(lib) = token.strip_prefix("-l") {
            println!("cargo:rustc-link-lib={lib}");
        } else if let Some(dir) = token.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={dir}");
        }
    }
}
