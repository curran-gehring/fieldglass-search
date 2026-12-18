#requires -Version 5.1
# Runs in an unused beta profile. Only run on a disposable test account.
param([string]$Setup = (Join-Path $PSScriptRoot 'Fieldglass-0.3.0-beta.1-windows-x64-setup.exe'))
$ErrorActionPreference='Stop'
$base=Join-Path $env:LOCALAPPDATA 'FieldglassBeta'
$link=Join-Path ([Environment]::GetFolderPath('Programs')) 'RustyFiles with Fieldglass Beta.lnk'
$Setup=(Resolve-Path -LiteralPath $Setup).Path
$checksum="$Setup.sha256"
if (!(Test-Path -LiteralPath $checksum) -or ((Get-Content -LiteralPath $checksum -Raw) -split '\s+')[0] -ne (Get-FileHash -LiteralPath $Setup).Hash){throw 'Verify installer checksum before testing'}
if ((Test-Path $base) -or (Test-Path $link) -or $env:FIELDGLASS_BETA_PROFILE) {throw 'An unused beta profile is required.'}
$env:Path="$env:SystemRoot\System32;$env:SystemRoot"
$env:FIELDGLASS_TESSERACT=$null
$dir=Join-Path $env:TEMP ('Fieldglass test '+[guid]::NewGuid())
New-Item -ItemType Directory -Path $dir | Out-Null
Write-Output "Test directory $dir"
function Invoke-SetupFile([string]$File,[string]$Log) {
 $proc=Start-Process -FilePath $File -ArgumentList ('/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /LOG="'+$dir+'\'+$Log+'.log"') -Wait -PassThru -WindowStyle Hidden
 if ($proc.ExitCode -ne 0){throw "Setup exited with $($proc.ExitCode). See $dir\$Log.log"}
}
Invoke-SetupFile $Setup 'install'
$exe="$base\bin\fieldglass.exe"
$hostExe="$base\bin\rustyfiles.exe"
$shortcut=(New-Object -ComObject WScript.Shell).CreateShortcut($link)
if($shortcut.TargetPath -ne $exe -or $shortcut.Arguments -ne ('--launch "'+$hostExe+'"')){throw 'Shortcut mismatch'}
$initial=& $exe --status | ConvertFrom-Json
if ($initial.folders.Count -ne 0 -or $initial.model_bytes -lt 800MB){throw 'Unexpected initial profile'}
Write-Output 'PASS install, Start shortcut and fresh index'
$doc=Join-Path $dir 'library'
New-Item -ItemType Directory -Path $doc | Out-Null
Set-Content -Path "$doc\notes.txt" -Value 'A rental contract for the warehouse was extended by two years.' -Encoding ASCII
Add-Type -AssemblyName System.Drawing
$bitmap=New-Object Drawing.Bitmap(800,200)
$gfx=[Drawing.Graphics]::FromImage($bitmap)
$gfx.Clear([Drawing.Color]::White)
$font=New-Object Drawing.Font('Arial',48)
$gfx.DrawString('BLUE ORCHARD',$font,[Drawing.Brushes]::Black,20,50)
$bitmap.Save("$doc\photo.png",[Drawing.Imaging.ImageFormat]::Png)
$gfx.Dispose(); $bitmap.Dispose(); $font.Dispose()
$bin="$base\bin\tools"
& "$bin\ffmpeg\ffmpeg.exe" -v error -f lavfi -i sine=frequency=440:duration=3 -y "$doc\sample.wav"
if ($LASTEXITCODE){throw 'FFmpeg failed'}
foreach ($tool in 'pdfimages','pdftotext','pdftoppm') {
 $p=Start-Process "$bin\poppler\bin\$tool.exe" -WindowStyle Hidden -Wait -PassThru -ArgumentList '-v' -RedirectStandardError "$dir\$tool.log"
 if ($p.ExitCode){throw "$tool failed"}
}
& $exe --index $doc | Out-Null
if ($LASTEXITCODE){throw 'Index failed'}
$state=(& $exe --status | ConvertFrom-Json).folders[0]
$state | ConvertTo-Json
if ($state.files -ne 3 -or $state.indexed_passages -lt 2 -or $state.recording_moments -lt 1 -or $state.photos -lt 1){throw 'Incomplete sample'}
function Assert-Result([string]$Query,[string]$File){
 $request=@{directory=$doc;query=$Query} | ConvertTo-Json -Compress
 $reply=$request | & $exe --stdio | ConvertFrom-Json
 if($reply.matches.path -notcontains "$doc\$File"){throw "No match for $Query"}
 Write-Output "PASS $Query -> $File"
}
Assert-Result 'BLUE ORCHARD' 'photo.png'
Assert-Result 'rental contract' 'notes.txt'
& $exe --remove-folder $doc | Out-Null
$empty=& $exe --status | ConvertFrom-Json
if ($empty.folders.Count -ne 0 -or !(Test-Path "$doc\notes.txt")){throw 'Removal mismatch'}
Write-Output 'PASS removal preserved originals'
$launchTime=[DateTime]::Now.AddSeconds(-1)
Start-Process -FilePath $exe -ArgumentList $shortcut.Arguments -WindowStyle Hidden | Out-Null
$deadline=[DateTime]::UtcNow.AddSeconds(50)
do {
 Start-Sleep -Milliseconds 750
 $app=Get-Process rustyfiles -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $hostExe -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
} until ($app -or [DateTime]::UtcNow -gt $deadline)
if (!$app -or !$app.Responding){throw 'No responsive beta window'}
Write-Output 'PASS responsive RustyFiles window'
[void]$app.CloseMainWindow()
if (!$app.WaitForExit(4000)){
 # Closing the window can leave a tray process. Test uninstall protection
 # before stopping only background processes from this disposable run.
 $blocked=Start-Process -FilePath "$base\uninstall\unins000.exe" -ArgumentList '/VERYSILENT /NORESTART /SUPPRESSMSGBOXES' -PassThru -WindowStyle Hidden -Wait
 if (!$blocked.ExitCode -or !(Test-Path $hostExe)){throw 'Running app was not protected'}
 Write-Output 'PASS blocked removal during background use'
 foreach($task in Get-Process rustyfiles,directlook -ErrorAction SilentlyContinue){
  if ($task.Path -in @($hostExe,"$base\bin\directlook.exe") -and $task.StartTime -gt $launchTime) {
   if ($task.MainWindowHandle -ne [IntPtr]::Zero){throw 'Test app has an open window'}
   Stop-Process -InputObject $task -ErrorAction Stop
   [void]$task.WaitForExit(5000)
  }
 }
}
Invoke-SetupFile "$base\uninstall\unins000.exe" 'uninstall'
if ((Test-Path $exe) -or (Test-Path $link) -or (Test-Path "$base\gemma2\embeddinggemma-2-Q8_0.gguf") -or !(Test-Path "$doc\notes.txt")){throw 'Uninstall mismatch'}
Write-Output 'PASS uninstall and original files preserved'
