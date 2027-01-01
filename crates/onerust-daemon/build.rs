use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src/thumb_ffi.c");

    let cflags_out = Command::new("pkg-config")
        .args(["--cflags", "gdk-pixbuf-2.0"])
        .output()
        .expect("pkg-config --cflags gdk-pixbuf-2.0 failed");
    assert!(
        cflags_out.status.success(),
        "gdk-pixbuf-2.0 development headers not found"
    );

    let libs_out = Command::new("pkg-config")
        .args(["--libs", "gdk-pixbuf-2.0"])
        .output()
        .expect("pkg-config --libs gdk-pixbuf-2.0 failed");
    assert!(
        libs_out.status.success(),
        "gdk-pixbuf-2.0 libraries not found"
    );

    let mut build = cc::Build::new();
    build.file("src/thumb_ffi.c");
    for flag in String::from_utf8_lossy(&cflags_out.stdout).split_whitespace() {
        build.flag(flag);
    }
    build.compile("onerust_daemon_thumb");

    for token in String::from_utf8_lossy(&libs_out.stdout).split_whitespace() {
        if let Some(lib) = token.strip_prefix("-l") {
            println!("cargo:rustc-link-lib={lib}");
        } else if let Some(dir) = token.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={dir}");
        }
    }
}
