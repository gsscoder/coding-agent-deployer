<#
.SYNOPSIS
Runs the cadep tests in WSL (Linux), from a Windows machine.
.PARAMETER Distro
WSL distribution name.
.PARAMETER CargoArgs
Extra arguments for `cargo test`, for example a test name filter.
.EXAMPLE
./tests/run-tests-wsl.ps1 target_key
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$Distro = 'Ubuntu-22.04',
    [Parameter(ValueFromRemainingArguments)][string[]]$CargoArgs
)

$ErrorActionPreference = 'Stop'

if ([System.Environment]::OSVersion.Platform -ne 'Win32NT') {
    Write-Error 'this script runs only on Windows: it starts the tests in WSL'
    exit 1
}
if (-not (Get-Command wsl.exe -ErrorAction SilentlyContinue)) {
    Write-Error 'wsl.exe not found: install WSL'
    exit 1
}

$repo = Split-Path -Parent $PSScriptRoot
# the target folder is in the Linux file system: a build on /mnt/c is slow and mixes with the Windows one
$bash = '. ~/.cargo/env && export CARGO_TARGET_DIR=~/cadep-target && cargo test "$@"'
wsl.exe -d $Distro --cd $repo -e bash -c $bash _ @CargoArgs
exit $LASTEXITCODE
