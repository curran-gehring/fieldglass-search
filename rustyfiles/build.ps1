param(
    [string]$Checkout = (Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'rustyfiles-fieldglass-beta'),
    [string]$Toolchain = '1.100.1'
)
$ErrorActionPreference = 'Stop'
$Checkout = [IO.Path]::GetFullPath($Checkout)
$upstream = '566067d971a7ee589d3fae86cdcf4a7529928d99'
$patch = Join-Path $PSScriptRoot 'fieldglass.patch'
$backend = Join-Path (Split-Path -Parent $PSScriptRoot) 'backend/Cargo.toml'

function Invoke-Checked {
    param([string]$Executable, [string[]]$CommandArguments)
    & $Executable @CommandArguments
    if ($LASTEXITCODE -ne 0) { throw "$Executable exited with code $LASTEXITCODE" }
}

if (-not (Test-Path -LiteralPath $Checkout)) {
    Invoke-Checked git @('clone','--no-checkout','--filter=blob:none','https://github.com/gelenmedya/rustyfiles.git',$Checkout)
    Invoke-Checked git @('-C',$Checkout,'checkout','--detach',$upstream)
}

$head = & git -C $Checkout rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or $head -ne $upstream) { throw "Expected RustyFiles $upstream. Choose an unused checkout folder." }
& git -C $Checkout apply --reverse --check $patch 2>$null
if ($LASTEXITCODE -ne 0) {
    if (& git -C $Checkout status --porcelain) { throw 'Choose a clean checkout for the beta build.' }
    Invoke-Checked git @('-C',$Checkout,'apply','--check',$patch)
    Invoke-Checked git @('-C',$Checkout,'apply',$patch)
}

if (!(& rustup toolchain list | Where-Object { $_.StartsWith("$Toolchain-") })) {
    Invoke-Checked rustup @('toolchain','install',$Toolchain,'--profile','minimal','--no-self-update')
}
Push-Location -LiteralPath $Checkout
try {
    Invoke-Checked cargo @("+$Toolchain",'build','--locked','-p','rf-app','-p','rf-shellguard','--bins')
    $outputs = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Checkout 'target' }
    Invoke-Checked (Join-Path $outputs 'debug/rustyfiles-shellguard.exe') @('--check')
} finally {
    Pop-Location
}
Invoke-Checked cargo @("+$Toolchain",'build','--locked','--release','--manifest-path',$backend,'--target-dir',(Join-Path (Split-Path -Parent $backend) 'target'))
