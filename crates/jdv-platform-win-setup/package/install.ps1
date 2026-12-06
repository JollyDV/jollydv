#Requires -RunAsAdministrator
# JollyDV for Windows: .\install.ps1 -RemoteAddress LIST|Any [-OpenH264 Yes|No] [-VirtualDisplay Trust|Off]
# [-JdvdArgs STRING] [-SelfSignedOk] [-Yes]. -RemoteAddress is required for a fresh install: who the firewall rule
# admits, a list of addresses and ranges, or Any for every address. An upgrade keeps the recorded one. The last
# lines of jdv-setup.exe's output give the rule's scope. Every decision is jdv-setup.exe's; this checks what only
# PowerShell can see.
[CmdletBinding()]
param(
    [ValidateSet('Yes', 'No')] [string] $OpenH264,
    [ValidateSet('Trust', 'Off')] [string] $VirtualDisplay,
    [string[]] $RemoteAddress,
    [string] $JdvdArgs,
    [switch] $SelfSignedOk,
    [switch] $Yes
)

if ($ExecutionContext.SessionState.LanguageMode -ne 'FullLanguage') {
    $mode = $ExecutionContext.SessionState.LanguageMode
    Write-Error "The installer needs FullLanguage mode, and this session is in $mode mode. See the guide."
    exit 1
}

# An unquoted list (-RemoteAddress 198.51.100.0/24, 203.0.113.0/24) arrives as an array: one comma-separated value.
$remote = $RemoteAddress -join ','
# Windows PowerShell 5.1 passes a value holding a double quote to a program altered, so such a value is refused.
foreach ($value in @($remote, $JdvdArgs)) {
    if ($value -match '\x22') {
        Write-Error 'A value holding a double quote would reach jdv-setup.exe altered, so it is refused.'
        exit 1
    }
}

# A flag whose value is empty is left out: Windows PowerShell 5.1 drops an empty argument.
$setupArgs = @('install', '--source', $PSScriptRoot)
if ($OpenH264) { $setupArgs += @('--openh264', $OpenH264.ToLowerInvariant()) }
if ($VirtualDisplay) { $setupArgs += @('--virtual-display', $VirtualDisplay.ToLowerInvariant()) }
if ($remote) { $setupArgs += @('--remote-address', $remote) }
if ($JdvdArgs) { $setupArgs += @('--jdvd-args', $JdvdArgs) }
if ($SelfSignedOk) { $setupArgs += '--self-signed-ok' }
if ($Yes) { $setupArgs += '--yes' }

$setup = Join-Path $PSScriptRoot 'jdv-setup.exe'
try { & $setup @setupArgs } catch { Write-Error "jdv-setup.exe did not start: $_"; exit 1 }
if ($null -eq $LASTEXITCODE) { Write-Error 'jdv-setup.exe gave no exit code.'; exit 1 }
exit $LASTEXITCODE
