#requires -Version 7.2
param(
 [Parameter(Mandatory)][string]$Stage,
 [Parameter(Mandatory)][string]$Crt,
 [string]$ModelCache
)
$ErrorActionPreference='Stop'
$Stage=[IO.Path]::GetFullPath($Stage)
if(Test-Path -LiteralPath $Stage){throw 'Supply a new staging directory.'}
foreach($sub in 'bin/tools/ocr/tessdata','gemma2','licenses'){
 New-Item -ItemType Directory -Path (Join-Path $Stage $sub) | Out-Null
}
$env:FIELDGLASS_BETA_PROFILE=$Stage
if ($ModelCache){
 foreach($name in 'embeddinggemma-2-Q8_0.gguf','mmproj-embeddinggemma-2-Q8_0.gguf'){
  Copy-Item -LiteralPath (Join-Path $ModelCache $name) -Destination "$Stage/gemma2"
 }
}
& "$PSScriptRoot/../backend/setup-model.ps1"
$runtime="$Stage/gemma2/runtime"
Get-ChildItem -LiteralPath $runtime -File -Filter '*.exe' | Where-Object Name -ne 'llama-server.exe' | Remove-Item
$eng="$Stage/bin/tools/ocr/tessdata/eng.traineddata"
curl.exe --fail --silent --show-error --location --retry 2 https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/87416418657359cb625c412a48b6e1d6d41c29bd/eng.traineddata -o $eng
if ($LASTEXITCODE -or (Get-FileHash $eng).Hash -ne '7D4322BD2A7749724879683FC3912CB542F19906C83BCC1A52132556427170B2'){throw 'Check OCR data'}
foreach($dir in $runtime,"$Stage/bin"){
 Copy-Item "$Crt/*.dll" -Destination $dir
}
Copy-Item "$PSScriptRoot/../LICENSE","$PSScriptRoot/../rustyfiles/RustyFiles-LICENSE","$PSScriptRoot/NOTICE.txt" -Destination "$Stage/licenses"
$notices=@(
 @('llama.cpp.txt','https://raw.githubusercontent.com/ggml-org/llama.cpp/b13435/LICENSE','94F29BBED6A22C35B992C5C6EBF0E7C92F13B836B90F36F461C9CF2F0F1D010D'),
 @('Apache-2.0.txt','https://www.apache.org/licenses/LICENSE-2.0.txt','CFC7749B96F63BD31C3C42B5C471BF756814053E847C10F3EB003417BC523D30'),
 @('Poppler-COPYING.txt','https://raw.githubusercontent.com/tsdgeos/poppler_mirror/master/COPYING','AB15FD526BD8DD18A9E77EBC139656BF4D33E97FC7238CD11BF60E2B9B8666C6')
)
foreach ($item in $notices) {
 $dest=Join-Path "$Stage/licenses" $item[0]
 curl.exe --max-time 45 --fail --silent --show-error --location $item[1] -o $dest
 if ($LASTEXITCODE -or (Get-FileHash -LiteralPath $dest).Hash -ne $item[2]){throw "Check third-party notice $dest"}
}
Copy-Item "$Stage/licenses/Apache-2.0.txt" -Destination "$Stage/licenses/Tesseract.txt"
Write-Host "Staged dependencies at $Stage"
