use std::process::Command;

fn main() {
    // Version and build date for the About window, like the Swift app's BuildInfo:
    // `git describe --tags --always`, overridable by the release workflow.
    let version = std::env::var("WEBMUX_VERSION").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| {
        Command::new("git")
            .args(["describe", "--tags", "--match", "v*", "--always", "--dirty"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "dev".into())
    });
    let date = std::env::var("WEBMUX_BUILD_DATE").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| Command::new("date")
        .arg("+%Y-%m-%d")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default());
    println!("cargo:rustc-env=WEBMUX_VERSION={version}");
    println!("cargo:rustc-env=WEBMUX_BUILD_DATE={date}");
    println!("cargo:rerun-if-env-changed=WEBMUX_VERSION");
    println!("cargo:rerun-if-env-changed=WEBMUX_BUILD_DATE");
    for path in [".git/HEAD", ".git/index", ".git/refs/tags"] {
        if std::path::Path::new(path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }

    tauri_build::build()
}
