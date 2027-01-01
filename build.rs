//! Build the Windows viewer once, on the machine producing the Rust binary.
use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("x86_64")
    {
        return;
    }
    // Keep the executable synchronous in shells while letting Explorer launch
    // it without a console on Windows 11 24H2 and later.
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let manifest = "src/desktop/propolis.manifest";
        println!("cargo::rerun-if-changed={manifest}");
        println!("cargo::rustc-link-arg-bin=propolis=/MANIFEST:EMBED");
        let path = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join(manifest);
        println!(
            "cargo::rustc-link-arg-bin=propolis=/MANIFESTINPUT:{}",
            path.display()
        );
    }
    for input in [
        "Propolis.cs",
        "Propolis.ico",
        "webview2/Microsoft.Web.WebView2.Core.dll",
        "webview2/Microsoft.Web.WebView2.WinForms.dll",
    ] {
        println!("cargo::rerun-if-changed=src/desktop/{input}");
    }

    let compiler =
        PathBuf::from(env::var_os("SystemRoot").expect("Windows build needs SystemRoot"))
            .join("Microsoft.NET/Framework64/v4.0.30319/csc.exe");
    let viewer = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("Propolis.exe");
    let status = Command::new(compiler)
        .current_dir("src/desktop")
        .args([
            "/nologo",
            "/target:winexe",
            "/platform:x64",
            "/optimize+",
            "/win32icon:Propolis.ico",
            "/reference:System.Drawing.dll",
            "/reference:System.Windows.Forms.dll",
            "/reference:webview2/Microsoft.Web.WebView2.Core.dll",
            "/reference:webview2/Microsoft.Web.WebView2.WinForms.dll",
        ])
        .arg(format!("/out:{}", viewer.display()))
        .arg("Propolis.cs")
        .status()
        .expect("Building the Windows desktop needs the .NET Framework 4.x C# compiler");
    assert!(
        status.success(),
        "Could not compile the Windows desktop host"
    );
}
