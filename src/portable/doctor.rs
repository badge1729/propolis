use super::*;
use crate::transport;
use std::env;

/// Inspect an installed toolchain and project without starting the service.
pub fn diagnose(project: &Path) -> Result<Value> {
    let location = serde_json::to_value(project)?;
    let mut findings = Vec::new();
    let mut issue = |code: &str, detail: String, fix: &str| {
        findings.push(json!({"code":code,"detail":detail,"action":fix}))
    };
    let toolchain = lean::toolchain(project).unwrap_or_else(|e| {
        issue("toolchain", e.to_string(), "Correct lean-toolchain.");
        String::new()
    });
    let palomar = match crate::publication::palomar_support(&toolchain) {
        Ok(()) => json!({"supported":true}),
        Err(error) => {
            json!({"supported":false,"detail":error.to_string(),"testedPin":"leanprover/lean4:v4.36.0"})
        }
    };
    let executable = env::current_exe()?.canonicalize()?;
    let binary = serde_json::to_value(&executable)?;
    let mut binaries = std::collections::BTreeSet::new();
    for dir in
        env::split_paths(&env::var_os("PATH").unwrap_or_default()).filter(|d| d.is_absolute())
    {
        for ext in if cfg!(windows) {
            &[".exe", ".cmd", ".ps1"][..]
        } else {
            &[""][..]
        } {
            let candidate = dir.join(format!("propolis{ext}"));
            if candidate.is_file()
                && let Ok(path) = candidate.canonicalize()
                && path != executable
            {
                binaries.insert(path);
            }
        }
    }
    if !binaries.is_empty() {
        issue(
            "path",
            format!("Other Propolis commands on PATH: {binaries:?}"),
            "Use the intended executable by absolute path or adjust PATH order.",
        );
    }
    let home = project.join(".propolis");
    let dir = if crate::local::directory(&home).unwrap_or(false) {
        home.as_path()
    } else {
        project
    };
    if let Err(e) = tempfile::NamedTempFile::new_in(dir) {
        issue(
            "permissions",
            e.to_string(),
            "Check write access and free disk space.",
        );
    }
    let compiler = lean::probe(project).unwrap_or_else(|e| {
        issue(
            "lean",
            format!("{e:#}"),
            "Check PATH and run propolis setup lean --project DIR.",
        );
        Value::Null
    });
    if let Err(e) = lean::dependencies(project, true) {
        issue(
            "dependencies",
            e.to_string(),
            "Review dependency pins and run lake build in the trusted project.",
        );
    }
    let database = Store::check_layout(project).unwrap_or_else(|e| {
        issue(
            "database",
            format!("{e:#}"),
            "Keep the project intact. Check the Propolis version and verify a copy before editing.",
        );
        false
    });
    let service = transport::service_running(project).unwrap_or_else(|e| {
        issue(
            "service",
            format!("{e:#}"),
            "Check service version, session directory and account.",
        );
        false
    });
    // The lease proves ownership even when reading the catalog fails.
    let readable = service && transport::observe(project, json!({"op":"list","limit":1}))
        .map(|_| true)
        .unwrap_or_else(|e| {
            issue("catalog", format!("{e:#}"), "Check the service connection and run propolis verify on the project before editing.");
            false
        });
    let environment = lean::fingerprint(project).map(Some).unwrap_or_else(|e| {
        issue(
            "environment",
            e.to_string(),
            "Check access to Lean sources and build files.",
        );
        None
    });
    Ok(
        json!({"palomar":palomar,"propolis":env!("CARGO_PKG_VERSION"),"project":location,"toolchain":toolchain,"executable":binary,
        "database":database,"environment":environment,"runtimes":crate::experiment::runtimes(),
        "externalImports":lean::EXTERNAL_IMPORTS,"leanChecked":false,"leanVersion":compiler["leanVersion"],"serviceRunning":service,"catalogReadable":readable,"findings":findings}),
    )
}
