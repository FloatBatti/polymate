#Requires -Version 7.5
<#
.SYNOPSIS
  Runs batrix.ps1 commands at a base commit and in the working tree, each in its own
  sandbox, and shows where their output differs.

.DESCRIPTION
  Use it to prove that a change leaves existing commands as they were. Both sides run in
  sandboxes built like the tests' (a repository copy, a fake Claude Code home, a claude
  shim, one local catalog skill), so nothing touches the network or this machine's setup.
  Paths, backup times and colors are normalized before comparing. Exits 1 when any
  command's output or exit code differs, 0 when all match.

.EXAMPLE
  ./tests/Compare-Output.ps1
  ./tests/Compare-Output.ps1 -Base main
  ./tests/Compare-Output.ps1 -Base HEAD~1 -Command 'list -Offline', 'doctor -Offline'
#>
[CmdletBinding()]
param(
  # The commit to compare against.
  [string] $Base = 'HEAD',
  # The commands to run, each with its arguments. 'install ...' runs on a fresh sandbox; the
  # others run after a plain install, so they see an installed setup.
  [string[]] $Command = @('list -Offline', 'doctor -Offline', 'install -DryRun -SkipPlugins', 'install -SkipPlugins', 'skills', 'tools -Offline', 'menu')
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'TestHelpers.ps1')

$work = Join-Path ([IO.Path]::GetTempPath()) "batrix-compare-$([guid]::NewGuid().ToString('N').Substring(0, 8))"

# Output with what differs between two equal runs taken out: sandbox paths, backup times.
function Format-Output([string] $Text, [string[]] $Roots) {
  foreach ($root in $Roots) {
    $full = [IO.Path]::GetFullPath($root)
    foreach ($form in @($full, $full.Replace('\', '/'), ($full -replace [regex]::Escape([Environment]::GetFolderPath('UserProfile')), '~'))) { $Text = $Text.Replace($form, '<SANDBOX>') }
  }
  return ($Text -replace 'float-\d{8}-\d{6}', 'float-<TIME>') -split "`n"
}

function Invoke-Side([string] $Name, [string] $Ref, [string] $Line, $SkillFrom) {
  $root = Join-Path $work "$Name-$([guid]::NewGuid().ToString('N').Substring(0, 6))"
  $sb = New-BatrixSandbox $root $Ref $SkillFrom
  $arguments = @($Line -split '\s+' | Where-Object { $_ })
  if ($arguments[0] -eq 'menu') {
    $run = Invoke-Batrix $sb -Environment @{ BATRIX_KEYS = 'Escape'; BATRIX_LINES = '30'; BATRIX_COLUMNS = '100' }
  } else {
    if ($arguments[0] -ne 'install') { [void] (Invoke-Batrix $sb @('install', '-SkipPlugins')) }
    $run = Invoke-Batrix $sb $arguments
  }
  return [pscustomobject]@{ Sandbox = $sb; Root = $root; Run = $run }
}

$differs = 0
try {
  foreach ($line in $Command) {
    # Not $base: PowerShell names ignore case, and $Base is a [string] parameter.
    $before = Invoke-Side 'base' $Base $line $null
    $after = Invoke-Side 'head' '' $line $before.Sandbox
    $roots = @($before.Root, $after.Root)
    $a = Format-Output $before.Run.Text $roots
    $b = Format-Output $after.Run.Text $roots
    $diff = Compare-Object $a $b -SyncWindow 0 -CaseSensitive
    if ($before.Run.ExitCode -eq $after.Run.ExitCode -and -not $diff) { Write-Host "same      $line"; continue }
    $differs++
    Write-Host "DIFFERS   $line (exit $($before.Run.ExitCode) -> $($after.Run.ExitCode))"
    foreach ($entry in $diff) { Write-Host ("  {0} {1}" -f $(if ($entry.SideIndicator -eq '<=') { '-' } else { '+' }), $entry.InputObject) }
  }
}
finally { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
exit ([int] ($differs -gt 0))
