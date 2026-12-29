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
        cargo run --locked --release --example research
        Assert-PropolisCheckPassed 'Resume and certify an investigation'
    }

    foreach ($module in Get-ChildItem -LiteralPath src/ui -Filter '*.js' -File) {
        node --check $module.FullName
        Assert-PropolisCheckPassed "JavaScript syntax in $($module.Name)"
    }
    node --test 'src/desktop/*.test.mjs'
    Assert-PropolisCheckPassed 'Desktop renderer tests'

    $previousBin = $env:PROPOLIS_EVAL_BIN
    try {
        if ($Full) {
            $metadata = cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json
            Assert-PropolisCheckPassed 'Find integration test executable'
            $name = if ($PSVersionTable.PSEdition -eq 'Desktop' -or $IsWindows) { 'propolis.exe' } else { 'propolis' }
            $env:PROPOLIS_EVAL_BIN = Join-Path $metadata.target_directory "release/$name"
        }
        node --test 'eval/*.test.mjs'
        Assert-PropolisCheckPassed 'Evaluation fixtures'
    }
    finally {
        $env:PROPOLIS_EVAL_BIN = $previousBin
    }
}
finally {
    Pop-Location
}
