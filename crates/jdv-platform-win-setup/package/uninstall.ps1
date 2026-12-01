#Requires -RunAsAdministrator
# JollyDV for Windows: .\uninstall.ps1 [-Purge] [-Yes], run from the install directory. A program can't delete
# its own file, so the installed jdv-setup.exe copies itself to a protected directory
# and prints the copy's path; the copy uninstalls from the installed manifest.
[CmdletBinding()]
param(
    [switch] $Purge,
    [switch] $Yes
)

if ($ExecutionContext.SessionState.LanguageMode -ne 'FullLanguage') {
    $mode = $ExecutionContext.SessionState.LanguageMode
    Write-Error "The uninstaller needs FullLanguage mode, and this session is in $mode mode. See the guide."
    exit 1
}

$manifest = Join-Path $PSScriptRoot 'setup-manifest.txt'
if (-not (Test-Path -LiteralPath $manifest -PathType Leaf)) {
    Write-Error "No installation here: $manifest is missing. Run the uninstall.ps1 in the install directory."
    exit 1
}

# 5.1 decodes a program's output in the console's code page, garbling a path that isn't ASCII: read it as UTF-8.
# Where that can't be set (no console), a garbled path fails to start below and nothing is removed.
$setup = Join-Path $PSScriptRoot 'jdv-setup.exe'
$encoding = [Console]::OutputEncoding
$changed = $false
try {
    try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false; $changed = $true } catch { Write-Warning "$_" }
    try { $staged = @(& $setup 'stage-uninstall') } catch { Write-Error "jdv-setup.exe did not start: $_"; exit 1 }
} finally {
    if ($changed) { [Console]::OutputEncoding = $encoding }
}
if ($null -eq $LASTEXITCODE) { Write-Error 'jdv-setup.exe gave no exit code.'; exit 1 }
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
if ($staged.Count -ne 1 -or -not $staged[0]) {
    Write-Error "jdv-setup.exe stage-uninstall printed $($staged.Count) lines, not one path."
    exit 1
}

$setupArgs = @('uninstall', '--manifest', $manifest)
if ($Purge) { $setupArgs += '--purge' }
if ($Yes) { $setupArgs += '--yes' }

# Out of the install directory, so this session does not hold it while it is removed.
Set-Location -LiteralPath $env:SystemRoot
$global:LASTEXITCODE = $null
try { & $staged[0] @setupArgs } catch { Write-Error "The staged jdv-setup.exe did not start: $_"; exit 1 }
if ($null -eq $LASTEXITCODE) { Write-Error 'The staged jdv-setup.exe gave no exit code.'; exit 1 }
exit $LASTEXITCODE
