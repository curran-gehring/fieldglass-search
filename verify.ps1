#requires -Version 7.2
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Checkout)
$ErrorActionPreference = 'Stop'
$pin = '566067d971a7ee589d3fae86cdcf4a7529928d99'
$patch = Join-Path $PSScriptRoot 'rustyfiles/fieldglass.patch'
$manifest = Join-Path $PSScriptRoot 'backend/Cargo.toml'
if ((& git -C $Checkout rev-parse HEAD) -ne $pin) {throw "Expected a RustyFiles checkout at $pin"}
& git -C $Checkout diff --cached --quiet HEAD
if ($LASTEXITCODE) {throw 'Use a checkout with an unchanged Git index.'}
& git -C $Checkout apply --check --cached $patch
if ($LASTEXITCODE) {throw 'The patch cannot be applied to the upstream index.'}
& cargo +1.100.1 test --locked --manifest-path $manifest
if ($LASTEXITCODE) {throw 'Backend tests failed.'}
Write-Host 'Patch check and backend tests passed.'
