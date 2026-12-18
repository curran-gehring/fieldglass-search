#requires -Version 7.2
[CmdletBinding()]
param(
    [string]$Checkout = (Join-Path (Split-Path -Parent $PSScriptRoot) 'rustyfiles-fieldglass-beta'),
    [switch]$CheckOnly,
    [switch]$SkipModel,
    [switch]$NoShortcut
)
$ErrorActionPreference='Stop'
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {throw 'Use Windows x64.'}
if ($env:FIELDGLASS_BETA_PROFILE) {throw 'Clear FIELDGLASS_BETA_PROFILE before installing.'}
if ([IO.Path]::GetFullPath($env:LOCALAPPDATA) -ne [Environment]::GetFolderPath('LocalApplicationData')) {throw 'Run from your normal Windows profile.'}
$homeDir=Join-Path $env:LOCALAPPDATA 'FieldglassBeta'
$bin=Join-Path $homeDir 'bin'
$marker=Join-Path $homeDir 'fieldglass-beta-install.txt'
$shortcut=Join-Path ([Environment]::GetFolderPath('Programs')) 'RustyFiles with Fieldglass Beta.lnk'
$required=@('git','rustup','cargo','ffmpeg','ffprobe','pdftotext','pdftoppm','pdfimages')
if (!$SkipModel) {$required+='curl.exe'}
$missing=@($required | Where-Object {!(Get-Command $_ -CommandType Application -ErrorAction SilentlyContinue)})
if ($missing.Count) {throw "Missing tools on PATH - $($missing -join ', ')"}
$vs=Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
if (!(Test-Path $vs) -or !(& $vs -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath)) {
    throw 'Install Visual Studio Build Tools with Desktop development with C++ and a Windows SDK.'
}
if (!(Get-Command tesseract.exe -ErrorAction SilentlyContinue) -and !(Test-Path "$env:ProgramFiles/Tesseract-OCR/tesseract.exe")) {Write-Warning 'Tesseract is missing. OCR will be unavailable.'}
if ($env:CARGO_TARGET_DIR -and ![IO.Path]::IsPathFullyQualified($env:CARGO_TARGET_DIR)) {throw 'Use an absolute CARGO_TARGET_DIR or leave it unset.'}
Write-Host 'Required build tools and decoders found.'
if ($CheckOnly) {return}
if ((Test-Path -LiteralPath $homeDir) -and ((Get-Item -LiteralPath $homeDir -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {throw 'Unexpected link at the install directory.'}
if ((Test-Path $homeDir) -and (!(Test-Path $marker) -or (Get-Content $marker -Raw).Trim() -ne 'FieldglassBeta-v1')) {throw "Unrecognized directory $homeDir. Move it aside before installing."}
if (Test-Path $bin) {throw 'Uninstall the previous beta before reinstalling. Keep its data to reuse the index.'}
if (!$NoShortcut -and (Test-Path $shortcut)) {throw 'A shortcut with the same name already exists.'}
$Checkout=[IO.Path]::GetFullPath($Checkout)
& "$PSScriptRoot/rustyfiles/build.ps1" -Checkout $Checkout
$appTarget=if ($env:CARGO_TARGET_DIR) {$env:CARGO_TARGET_DIR} else {Join-Path $Checkout 'target'}
$providerTarget=Join-Path $PSScriptRoot 'backend/target'
New-Item -Type Directory -Path $homeDir -Force | Out-Null
Set-Content -LiteralPath $marker -Value 'FieldglassBeta-v1'
$stage=Join-Path $homeDir ('stage-'+[guid]::NewGuid())
New-Item -Type Directory -Path $stage | Out-Null
try {
    foreach ($exe in 'rustyfiles.exe','directlook.exe','rustyfiles-shellguard.exe') {
        Copy-Item -LiteralPath (Join-Path $appTarget "debug/$exe") -Destination $stage
    }
    Copy-Item -LiteralPath (Join-Path $providerTarget 'release/fieldglass.exe') -Destination $stage
    if (!$SkipModel) { & "$PSScriptRoot/backend/setup-model.ps1" }
    Move-Item -LiteralPath $stage -Destination $bin
    if (!$NoShortcut) {
        $link=(New-Object -ComObject WScript.Shell).CreateShortcut($shortcut)
        $link.TargetPath=Join-Path $bin 'fieldglass.exe'
        $link.Arguments='--launch "'+(Join-Path $bin 'rustyfiles.exe')+'"'
        $link.WorkingDirectory=$bin
        $link.IconLocation=(Join-Path $bin 'rustyfiles.exe')+',0'
        $link.Save()
    }
    Write-Host "Installed Fieldglass Beta in $bin"
} finally {
    if (Test-Path -LiteralPath $stage) {Remove-Item -LiteralPath $stage -Recurse -Force}
}
