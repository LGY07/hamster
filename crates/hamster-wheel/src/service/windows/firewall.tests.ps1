# Runs the production script with in-memory firewall commands; changes no system rules.
$ErrorActionPreference = 'Stop'
$script:rules = @()
$script:created = 0
$script:updated = 0
$script:removed = 0
function Get-NetFirewallRule { param($PolicyStore, $ErrorAction) return $script:rules }
function New-NetFirewallRule {
    param($PolicyStore,$Name,$DisplayName,$Description,$Direction,$Action,$Enabled,$Profile,$Program,$Protocol,$LocalPort,$RemotePort,$LocalAddress,$RemoteAddress,$InterfaceType,$EdgeTraversalPolicy,$Service,$Group)
    $script:created++
    $script:rules = @([pscustomobject]$PSBoundParameters)
}
function Set-NetFirewallRule {
    param($PolicyStore,$Name,$NewDisplayName,$Description,$Direction,$Action,$Enabled,$Profile,$Program,$Protocol,$LocalPort,$RemotePort,$LocalAddress,$RemoteAddress,$InterfaceType,$EdgeTraversalPolicy,$Service)
    if ($args.Count -ne 0) { throw 'Unexpected update arguments' }
    $script:updated++
    $script:rules = @([pscustomobject](@{Group='HamsterWheel.Managed'} + $PSBoundParameters))
}
function Remove-NetFirewallRule {
    param($PolicyStore,$Name,$ErrorAction)
    $script:removed++
    $script:rules = @()
}
function Assert($condition, $message) { if (-not $condition) { throw $message } }
$production = [scriptblock]::Create($env:HAMSTER_FIREWALL_SCRIPT.Replace('exit 0','return').Replace('exit 1',"throw 'Firewall script failed'"))
$env:HAMSTER_FIREWALL_ACTION = 'install'
$env:HAMSTER_FIREWALL_EXE = 'D:\带空格 $test''s\hamster-wheel.exe'
$env:HAMSTER_FIREWALL_PORT = '24800'
& $production
Assert ($script:created -eq 1) 'First install must create one rule'
Assert ($script:rules[0].Program -eq $env:HAMSTER_FIREWALL_EXE) 'Path must be preserved literally'
Assert ($script:rules[0].RemoteAddress -eq 'LocalSubnet') 'Scope must be local subnet'
Assert ($script:rules[0].Protocol -eq 'UDP') 'Protocol must be UDP'
& $production
Assert ($script:created -eq 1 -and $script:updated -eq 1) 'Repeated install must update, not duplicate'
$env:HAMSTER_FIREWALL_PORT = '24900'
$env:HAMSTER_FIREWALL_EXE = 'D:\moved\hamster-wheel.exe'
& $production
Assert ($script:rules[0].LocalPort -eq 24900) 'New port must replace the old one'
Assert ($script:rules[0].Program -eq $env:HAMSTER_FIREWALL_EXE) 'New executable must replace old path'
$env:HAMSTER_FIREWALL_ACTION = 'remove'
& $production
& $production
Assert ($script:removed -eq 1) 'Repeated removal must tolerate missing rule'
$script:rules = @([pscustomobject]@{Name='HamsterWheel.Managed.StreamUdp'; Group='Another owner'})
$failed = $false
try { & $production } catch { $failed = $true }
Assert $failed 'Foreign rule collision must fail'
Assert ($script:rules.Count -eq 1 -and $script:removed -eq 1) 'Foreign rules must survive'
Write-Output 'Firewall lifecycle regression PASS'
