$ErrorActionPreference = 'Stop'
$profile = if ($env:FIELDGLASS_BETA_PROFILE) { $env:FIELDGLASS_BETA_PROFILE } else { Join-Path $env:LOCALAPPDATA 'FieldglassBeta' }
$modelDir = Join-Path $profile 'gemma2'
New-Item -ItemType Directory -Path $modelDir -Force | Out-Null

function Get-VerifiedAsset {
    param([string]$Url, [string]$Path, [string]$Sha256)
    if ((Test-Path -LiteralPath $Path) -and (Get-FileHash -LiteralPath $Path).Hash -eq $Sha256) {
        return
    }
    $partial = "$Path.partial"
    try {
        curl.exe --fail --location --silent --show-error --connect-timeout 20 --retry 2 $Url --output $partial
        if ($LASTEXITCODE -ne 0 -or (Get-FileHash -LiteralPath $partial).Hash -ne $Sha256) {
            throw "Could not verify download: $Path"
        }
        [IO.File]::Move($partial, $Path, $true)
    } finally {
        if (Test-Path -LiteralPath $partial) { Remove-Item -LiteralPath $partial }
    }
}

$source = 'https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/6ea3e3a309d12a4779cfda98b8c19800d2d5da71'
$core = 'embeddinggemma-2-Q8_0.gguf'
$projector = 'mmproj-embeddinggemma-2-Q8_0.gguf'
Get-VerifiedAsset "$source/$core" (Join-Path $modelDir $core) '2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135'
Get-VerifiedAsset "$source/$projector" (Join-Path $modelDir $projector) '0531309472a6bc6f4b146c3736eee7795ec9db1903c25490d3c937490cef6dd8'

$runtime = Join-Path $modelDir 'runtime'
$version = Join-Path $runtime 'fieldglass-version.txt'
if ((Test-Path -LiteralPath (Join-Path $runtime 'llama-server.exe')) -and
    (Test-Path -LiteralPath $version) -and (Get-Content -LiteralPath $version -Raw).Trim() -eq 'b13435') {
    return
}
$zipName = 'llama-b13435-bin-win-cpu-x64.zip'
$archive = Join-Path $modelDir $zipName
Get-VerifiedAsset "https://github.com/ggml-org/llama.cpp/releases/download/b13435/$zipName" $archive '370cb8d2d0c1735a5fb83eec6d4a6916f39566b9fbb864baee9f0d409b47189c'
Expand-Archive -LiteralPath $archive -DestinationPath $runtime -Force
Set-Content -LiteralPath $version -Value 'b13435'
Remove-Item -LiteralPath $archive
