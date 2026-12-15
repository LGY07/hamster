$ErrorActionPreference = 'Stop'
$gccRoot = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$workspace = (Resolve-Path (Join-Path $gccRoot '../..')).Path
$exePath = Join-Path $workspace 'android/build/gcc-inter-arrival-oracle.exe'
& clang++ -std=c++20 -I "$PSScriptRoot/shim" -I "$gccRoot/upstream" "$PSScriptRoot/inter_arrival.cc" "$gccRoot/upstream/modules/congestion_controller/goog_cc/inter_arrival_delta.cc" -o $exePath
if ($LASTEXITCODE -ne 0) { throw 'Upstream oracle compile failed' }
Get-Content -LiteralPath "$PSScriptRoot/input.txt" | & $exePath | Set-Content -Encoding ascii -LiteralPath "$PSScriptRoot/inter_arrival.txt"
if ($LASTEXITCODE -ne 0) { throw 'Upstream oracle execution failed' }
