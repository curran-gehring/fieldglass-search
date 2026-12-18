#requires -Version 7.2
[CmdletBinding(SupportsShouldProcess)]
param([switch]$RemoveData)
$ErrorActionPreference='Stop'
if (!$IsWindows) {throw 'Use Windows PowerShell 7.'}
$base=[IO.Path]::GetFullPath([Environment]::GetFolderPath('LocalApplicationData'))
if ([IO.Path]::GetFullPath($env:LOCALAPPDATA) -ne $base) {throw 'Run from your normal Windows profile.'}
$dir=Join-Path $base 'FieldglassBeta'
$bin=Join-Path $dir 'bin'
$marker=Join-Path $dir 'fieldglass-beta-install.txt'
if (!(Test-Path -LiteralPath $dir)) {Write-Host 'No beta installation found.';return}
foreach ($item in $dir,$bin,$marker) {
    if ((Test-Path -LiteralPath $item) -and ((Get-Item -Force -LiteralPath $item).Attributes -band [IO.FileAttributes]::ReparsePoint)) {throw "Unexpected link at $item"}
}
if (!(Test-Path -LiteralPath $marker) -or (Get-Content -LiteralPath $marker -Raw).Trim() -ne 'FieldglassBeta-v1') {throw 'This is not a recognized beta installation.'}
function Get-FieldglassBetaProcess {
    Get-Process -Name fieldglass,rustyfiles*,directlook,llama-server -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith("$dir\",[StringComparison]::OrdinalIgnoreCase) }
}
$action=if ($RemoveData) {'Remove beta software, local index, models and settings'}else{'Remove beta software and retain data'}
if (!$PSCmdlet.ShouldProcess($dir,$action)) {return}
if (Get-FieldglassBetaProcess | Where-Object { $_.Name -like 'rustyfiles*' -or $_.Name -eq 'directlook' }) {
    throw 'Exit the beta app and DirectLook first. If still running, sign out and back in before uninstalling.'
}
$stop=Join-Path $dir 'stop-workers'
if (Test-Path -LiteralPath $stop) {throw 'An uninstall is already pending.'}
New-Item -Type File -Path $stop | Out-Null
try {
    $deadline=[DateTime]::UtcNow.AddSeconds(45)
    while (Get-FieldglassBetaProcess) {
        if ([DateTime]::UtcNow -ge $deadline) {throw 'A beta worker is busy. Retry after it finishes or sign out and back in.'}
        Start-Sleep -Milliseconds 500
    }
    $link=Join-Path ([Environment]::GetFolderPath('Programs')) 'RustyFiles with Fieldglass Beta.lnk'
    if ((Test-Path -LiteralPath $link) -and (New-Object -ComObject WScript.Shell).CreateShortcut($link).TargetPath -eq (Join-Path $bin 'fieldglass.exe')) {
        Remove-Item -LiteralPath $link
    }
    if ($RemoveData) {
        Remove-Item -LiteralPath $dir -Recurse -Force
    } elseif (Test-Path -LiteralPath $bin) {
        foreach ($name in 'fieldglass.exe','directlook.exe','rustyfiles-shellguard.exe','rustyfiles.exe') {
            $file=Join-Path $bin $name
            if (Test-Path -LiteralPath $file -PathType Leaf) {Remove-Item -LiteralPath $file}
        }
        if (!(Get-ChildItem -LiteralPath $bin -Force)) {Remove-Item -LiteralPath $bin}
    }
} finally {
    if (Test-Path -LiteralPath $stop) {Remove-Item -LiteralPath $stop}
}
Write-Host 'Fieldglass Beta uninstalled.'
