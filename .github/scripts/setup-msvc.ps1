$ErrorActionPreference = 'Stop'

if (![OperatingSystem]::IsWindows()) { throw 'MSVC setup requires Windows' }
if (!$env:GITHUB_ENV -or !$env:GITHUB_PATH) { throw 'GitHub Actions environment files are required' }

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
if (!(Test-Path -LiteralPath $vswhere)) { throw 'Visual Studio Installer vswhere.exe was not found' }
$installation = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -ne 0 -or !$installation) { throw 'Visual Studio with x64 MSVC tools was not found' }

$before = @{}
Get-ChildItem Env: | ForEach-Object { $before[$_.Name] = $_.Value }
$module = Join-Path $installation 'Common7/Tools/Microsoft.VisualStudio.DevShell.dll'
Import-Module $module
Enter-VsDevShell -VsInstallPath $installation -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'

foreach ($tool in 'cl.exe', 'link.exe', 'lib.exe') {
    $command = Get-Command $tool -CommandType Application -ErrorAction Stop
    if (!$command.Source.StartsWith($installation + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw "MSVC setup resolved $tool outside the selected Visual Studio installation"
    }
}
if ($env:VSCMD_ARG_TGT_ARCH -ne 'x64' -or $env:VSCMD_ARG_HOST_ARCH -ne 'x64') {
    throw 'MSVC setup did not select an x64 host and target'
}
if (!$env:VCToolsRedistDir -or !(Test-Path -LiteralPath $env:VCToolsRedistDir)) {
    throw 'MSVC runtime redistributable directory was not found'
}

# Persist only changes introduced by the developer shell, not the job's secrets.
Get-ChildItem Env: | Where-Object {
    $_.Name -ne 'Path' -and (!$before.ContainsKey($_.Name) -or $before[$_.Name] -cne $_.Value)
} | ForEach-Object {
    $delimiter = 'MSVC_' + [Guid]::NewGuid().ToString('N')
    @("$($_.Name)<<$delimiter", $_.Value, $delimiter) | Add-Content -LiteralPath $env:GITHUB_ENV -Encoding utf8
}
# GitHub prepends each entry, so write them in reverse to keep MSVC's order.
$originalPaths = @($before['Path'] -split ';' | Where-Object { $_ })
$newPaths = @($env:Path -split ';' | Where-Object { $_ -and $_ -notin $originalPaths } | Select-Object -Unique)
if ($newPaths.Count -gt 0) {
    [Array]::Reverse($newPaths)
    $newPaths | Add-Content -LiteralPath $env:GITHUB_PATH -Encoding utf8
}
Write-Output "Configured MSVC x64 from $installation"
