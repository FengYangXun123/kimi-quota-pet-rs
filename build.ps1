# Local workstation build helper (keeps toolchain/cache/target on D:). Standard users can run `cargo build --release`.
param([string]$Profile = "release")
$ErrorActionPreference = "Stop"
if (Test-Path 'D:\rust') {
    $env:RUSTUP_HOME = 'D:\rust\rustup'
    $env:CARGO_HOME = 'D:\rust\cargo'
    $env:TEMP = 'D:\rust\temp'
    $env:TMP = 'D:\rust\temp'
    $env:CARGO_TARGET_DIR = 'D:/rust/target/kimi-quota-pet'
    $mingwBin = 'D:\rust\mingw-bin\mingw64\bin'
    if (Test-Path $mingwBin) { $env:Path = "D:\rust\cargo\bin;$mingwBin;" + $env:Path }
    else { $env:Path = "D:\rust\cargo\bin;" + $env:Path }
    New-Item -ItemType Directory -Force -Path 'D:\rust\temp' | Out-Null
}
Set-Location $PSScriptRoot
if ($Profile -eq "release") {
    & cargo build --release
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $outExe = if ($env:CARGO_TARGET_DIR) { Join-Path $env:CARGO_TARGET_DIR 'release\kimi-quota-pet.exe' } else { Join-Path $PSScriptRoot 'target\release\kimi-quota-pet.exe' }
    Copy-Item $outExe (Join-Path $PSScriptRoot 'kimi-quota-pet.exe') -Force
    Write-Host "Built and copied to $PSScriptRoot\kimi-quota-pet.exe"
} else {
    & cargo build
    exit $LASTEXITCODE
}
