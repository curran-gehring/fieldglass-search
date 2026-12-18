#requires -Version 7.2
# Run in a separate PowerShell process. Requires a loopback SMB share of the Users directory.
# Creates disposable folders with unique names on the local disk. Leaves them for inspection.
param([Parameter(Mandatory)][string]$Provider)
$ErrorActionPreference='Stop'
$exe=(Resolve-Path -LiteralPath $Provider).Path
$drive='Y:'
if (!(Test-Path "\\localhost\Users\$env:USERNAME")){throw 'Loopback Users share is unavailable.'}
if ((Test-Path Y:\) -or (Get-SmbMapping -LocalPath $drive -ErrorAction SilentlyContinue)) {throw 'Drive already used'}
$tag='fg-test-'+[guid]::NewGuid()
$base=Join-Path $env:USERPROFILE $tag
$remote="\\localhost\Users\$env:USERNAME\$tag"
$oldProfile=$env:FIELDGLASS_BETA_PROFILE
$env:FIELDGLASS_BETA_PROFILE=Join-Path $env:TEMP $tag
$root='Y:\library'
$docs=Join-Path $base 'library\nested'
New-Item -ItemType Directory -Path $docs | Out-Null
$remote; $base; $env:FIELDGLASS_BETA_PROFILE
function Connect-Fixture {New-SmbMapping -LocalPath $drive -RemotePath $remote -Persistent $false | Out-Null; if(!(Test-Path $root)){throw 'Mapping inaccessible'}}
function Disconnect-Fixture {if ((Get-SmbMapping -LocalPath $drive -ErrorAction SilentlyContinue).RemotePath -eq $remote){Remove-SmbMapping -LocalPath $drive -Force}}
function Read-State {(& $exe --status | ConvertFrom-Json).folders[0]}
function Wait-State($label,$test) {
 $timer=[Diagnostics.Stopwatch]::StartNew()
 do {
 $f=Read-State
 if (& $test){Write-Output "$label $([int]$timer.Elapsed.TotalSeconds)s files=$($f.files) passages=$($f.indexed_passages) mode=$($f.live_updates) queued=$($f.pending_changes)";return}
 Start-Sleep -Milliseconds 700
 }while ($timer.Elapsed.TotalSeconds -lt 180)
 $f | ConvertTo-Json; throw "Timeout $label"
}
try {
 Connect-Fixture
 1..300 | ForEach-Object {[IO.File]::WriteAllText("$docs\$_.txt","initial record $_")}
 & $exe --index $root | Out-Null
 $watch=Start-Process $exe -WindowStyle Hidden -ArgumentList '--watch' -PassThru
 Wait-State 'online' {$f.files -eq 300 -and $f.live_updates -eq 'Watching'}
 301..500 | ForEach-Object {[IO.File]::WriteAllText("$docs\$_.txt","burst record $_")}
 Wait-State 'in flight' {$f.pending_changes -gt 0 -or $f.files -gt 300}
 Disconnect-Fixture
 if(Test-Path $root){throw 'Drive still accessible'}
 Wait-State 'disconnected' {$f.live_updates -like 'Offline*' -and $f.files -ge 300}
 [IO.File]::WriteAllText("$docs\1.txt",'revised nectarine ledger')
 [IO.File]::Delete("$docs\2.txt")
 [IO.File]::Move("$docs\3.txt","$docs\renamed.txt")
 [IO.File]::WriteAllText("$docs\added.txt",'blueberry archive')
 Start-Sleep -Seconds 20
 if((Read-State).files -lt 300){throw 'Lost offline rows'}
 Connect-Fixture
 Wait-State 'recovered' {$f.live_updates -eq 'Watching' -and $f.files -eq 500 -and !$f.scan_issue -and $f.indexed_passages -eq 500 -and $f.pending_changes -eq 0}
 [IO.File]::WriteAllText("$docs\after.txt",'connected again')
 Wait-State 'post-reconnect' {$f.files -eq 501 -and $f.pending_changes -eq 0}
} finally {
 if ($watch){New-Item -ItemType File -Path "$env:FIELDGLASS_BETA_PROFILE\stop-workers" -Force | Out-Null; $watch.WaitForExit(15000)}
 Disconnect-Fixture
 $env:FIELDGLASS_BETA_PROFILE=$oldProfile
}
