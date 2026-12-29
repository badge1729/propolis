# Run from any directory. Use -Full to include live checks with the pinned Lean toolchain.
param([switch] $Full)

$ErrorActionPreference = 'Stop'

# Native commands can fail without throwing a PowerShell exception.
function Assert-PropolisCheckPassed([string] $Step) {
    if ($LASTEXITCODE -ne 0) {
        throw "$Step failed with exit code $LASTEXITCODE."
    }
}

Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    cargo fmt --all -- --check
    Assert-PropolisCheckPassed 'Formatting'

    cargo clippy --locked --all-targets -- -D warnings
    Assert-PropolisCheckPassed 'Clippy'

    $previousFlags = $env:RUSTDOCFLAGS
    try {
        $env:RUSTDOCFLAGS = '-D warnings'
        cargo doc --locked --no-deps
        Assert-PropolisCheckPassed 'Documentation'
    }
    finally {
        $env:RUSTDOCFLAGS = $previousFlags
    }

    if ($Full) {
        cargo test --locked --release -- --include-ignored --test-threads=1
    }
    else {
        cargo test --locked --release
    }
    Assert-PropolisCheckPassed 'Rust tests'
    if ($Full) {
        cargo run --locked --release --example handoff
        Assert-PropolisCheckPassed 'Two-agent handoff'
    }

    foreach ($module in Get-ChildItem -LiteralPath src/ui -Filter '*.js' -File) {
        node --check $module.FullName
        Assert-PropolisCheckPassed "JavaScript syntax in $($module.Name)"
    }
    node --test 'src/desktop/*.test.mjs'
    Assert-PropolisCheckPassed 'Desktop renderer tests'
}
finally {
    Pop-Location
}
