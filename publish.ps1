param(
    [switch]$Install,
    [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"

# rustup puts cargo on the user PATH; a shell started before the install may not have it.
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
    if (Test-Path (Join-Path $cargoBin "cargo.exe")) {
        $env:PATH = "$cargoBin;$env:PATH"
    }
}

Push-Location $PSScriptRoot
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

    New-Item -ItemType Directory -Force $OutDir | Out-Null
    Copy-Item "target\release\OboPhotoViewer.exe" $OutDir -Force

    $exe = Get-Item (Join-Path $OutDir "OboPhotoViewer.exe")
    "{0}  ({1:N0} KB)" -f $exe.FullName, ($exe.Length / 1KB)

    if ($Install) {
        & $exe.FullName --install
    }
}
finally {
    Pop-Location
}
