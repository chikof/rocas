# Builds target\installer\rocas-setup.exe with Inno Setup 6. Each folder holds
# rocas.exe and rocasw.exe for that kind of processor.
param(
    [Parameter(Mandatory)] [string] $X64,
    [Parameter(Mandatory)] [string] $Arm64
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$version = (Select-String -Path "$root\Cargo.toml" -Pattern '^version = "(.+)"$').Matches[0].Groups[1].Value
$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (-not (Test-Path $iscc)) { choco install innosetup -y --no-progress }
& $iscc /Q "/DVersion=$version" "/DX64=$(Resolve-Path $X64)" "/DArm64=$(Resolve-Path $Arm64)" "$PSScriptRoot\rocas.iss"
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed with $LASTEXITCODE" }
