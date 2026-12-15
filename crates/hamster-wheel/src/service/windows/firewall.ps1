$ErrorActionPreference = 'Stop'
try {
    $ruleName = 'HamsterWheel.Managed.StreamUdp'
    $group = 'HamsterWheel.Managed'
    $existing = @(Get-NetFirewallRule -PolicyStore PersistentStore -ErrorAction Stop | Where-Object Name -eq $ruleName)
    if ($existing | Where-Object Group -ne $group) {
        throw 'The reserved firewall rule name belongs to another owner; no rule was modified.'
    }
    switch ($env:HAMSTER_FIREWALL_ACTION) {
        'install' {
            $port = [uint16]$env:HAMSTER_FIREWALL_PORT
            if ($port -eq 0 -or -not [IO.Path]::IsPathRooted($env:HAMSTER_FIREWALL_EXE)) {
                throw 'A fixed UDP port and absolute executable path are required.'
            }
            $parameters = @{
                PolicyStore = 'PersistentStore'
                Name = $ruleName
                DisplayName = 'Hamster Wheel streaming (local subnet)'
                Description = 'Managed by hamster-wheel service install/uninstall.'
                Direction = 'Inbound'
                Action = 'Allow'
                Enabled = 'True'
                Profile = 'Any'
                Program = $env:HAMSTER_FIREWALL_EXE
                Protocol = 'UDP'
                LocalPort = $port
                RemotePort = 'Any'
                LocalAddress = 'Any'
                RemoteAddress = 'LocalSubnet'
                InterfaceType = 'Any'
                EdgeTraversalPolicy = 'Block'
                Service = 'Any'
            }
            if ($existing.Count -eq 0) {
                New-NetFirewallRule @parameters -Group $group | Out-Null
            } else {
                $parameters.Remove('DisplayName')
                Set-NetFirewallRule @parameters -NewDisplayName 'Hamster Wheel streaming (local subnet)' | Out-Null
            }
        }
        'remove' {
            if ($existing.Count -gt 0) {
                Remove-NetFirewallRule -PolicyStore PersistentStore -Name $ruleName -ErrorAction Stop
            }
        }
        default { throw 'Unknown firewall operation.' }
    }
    exit 0
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
