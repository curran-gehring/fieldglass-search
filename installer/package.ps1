#requires -Version 7.2
param(
 [Parameter(Mandatory)][string]$Stage,
 [Parameter(Mandatory)][string]$HostBuild,
 [Parameter(Mandatory)][string]$Provider,
 [Parameter(Mandatory)][string]$Output,
 [string]$Compiler = "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
)
$ErrorActionPreference='Stop'
$Stage=(Resolve-Path -LiteralPath $Stage).Path
$Output=[IO.Path]::GetFullPath($Output)
$null=New-Item -ItemType Directory -Path $Output -Force
foreach ($file in 'directlook.exe','rustyfiles-shellguard.exe','rustyfiles.exe') {
 Copy-Item -LiteralPath (Join-Path $HostBuild $file) -Destination "$Stage/bin"
}
Copy-Item -LiteralPath $Provider -Destination "$Stage/bin/fieldglass.exe"
foreach ($file in 'bin/tools/ffmpeg/ffmpeg.exe','bin/tools/ffmpeg/ffprobe.exe','bin/tools/ocr/tesseract.exe','bin/tools/ocr/tessdata/eng.traineddata','bin/tools/poppler/bin/pdftotext.exe','bin/tools/poppler/bin/pdftoppm.exe','bin/tools/poppler/bin/pdfimages.exe','gemma2/runtime/llama-server.exe','gemma2/embeddinggemma-2-Q8_0.gguf','gemma2/mmproj-embeddinggemma-2-Q8_0.gguf'){
 if(!(Test-Path -LiteralPath (Join-Path $Stage $file) -PathType Leaf)){throw "Missing asset $file"}
}
$files=Get-ChildItem -LiteralPath $Stage -Recurse -Force
if ($files | Where-Object {($_.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $_.Name -match '\.(pdb|log|sqlite.*|env|key|pfx|lnk|py)$'}){throw 'Unexpected data in staging directory'}
foreach ($file in 'fieldglass.exe','rustyfiles.exe','directlook.exe','rustyfiles-shellguard.exe') {
 $bytes=[IO.File]::ReadAllBytes("$Stage/bin/$file")
 foreach ($encoding in [Text.Encoding]::ASCII,[Text.Encoding]::Unicode) {
  if ($encoding.GetString($bytes).IndexOf($env:USERNAME,[StringComparison]::OrdinalIgnoreCase) -ge 0){throw "Review local build path in $file"}
 }
}
& $Compiler /Q "/DStage=$Stage" "/O$Output" "$PSScriptRoot/Fieldglass.iss"
if ($LASTEXITCODE){throw 'Installer compilation failed'}
$name='Fieldglass-0.3.0-beta.1-windows-x64-setup.exe'
$hash=(Get-FileHash -LiteralPath "$Output/$name").Hash.ToLowerInvariant()
"$hash  $name" | Set-Content -LiteralPath "$Output/$name.sha256" -Encoding ascii
Get-Item -LiteralPath "$Output/$name" | Select-Object Name,Length
Write-Output $hash
