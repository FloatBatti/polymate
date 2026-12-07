# float-ai bootstrap installer.
#
# Runs on Windows PowerShell 5.1 and PowerShell 7 (Windows, macOS, Linux), as a file or piped:
#   irm https://raw.githubusercontent.com/FloatBatti/float-ai/main/install.ps1 | iex
#
# It checks git, PowerShell 7.5+ (pwsh) and Claude Code, clones float-ai (or updates an
# existing clone), puts the float-ai command on PATH and opens the float-ai menu.
#
# Options (environment variables):
#   FLOAT_AI_HOME      Folder to clone into. Default: <home>/float-ai
#   FLOAT_AI_REPO      Repository to clone. Default: https://github.com/FloatBatti/float-ai.git
#   FLOAT_AI_YES=1     Answer yes to every question (installing git or PowerShell with winget).
#   FLOAT_AI_SKIP_RUN=1  Only clone or update; do not run float.ps1.
#
# There is no param block on purpose: piped scripts cannot take parameters.

# Run as a file: the script's exit code is returned. Piped through iex: never call exit,
# which would close the user's PowerShell window; set $LASTEXITCODE instead.
# The body runs in its own scope so nothing leaks into the user's session. Its output is not
# captured, so git, winget and the float-ai menu keep the real console.
$FloatAiFromFile = [bool]$MyInvocation.MyCommand.Path
$FloatAiExitCode = 0

& {
  $MinPwsh = [version]'7.5'
  $IsWin = ($env:OS -eq 'Windows_NT')
  $IsMac = (-not $IsWin) -and (Test-Path '/System/Library/CoreServices')
  $HomeDir = [Environment]::GetFolderPath('UserProfile')
  if (-not $HomeDir) { $HomeDir = $HOME }
  $Dir = if ($env:FLOAT_AI_HOME) { $env:FLOAT_AI_HOME } else { Join-Path $HomeDir 'float-ai' }
  $Repo = if ($env:FLOAT_AI_REPO) { $env:FLOAT_AI_REPO } else { 'https://github.com/FloatBatti/float-ai.git' }
  $AutoYes = ($env:FLOAT_AI_YES -eq '1')
  $SkipRun = ($env:FLOAT_AI_SKIP_RUN -eq '1')

  function Write-Step([string] $Status, [string] $Text) {
    $color = switch ($Status) {
      'ok'         { 'Green' }
      'missing'    { 'Yellow' }
      'warning'    { 'Yellow' }
      'installing' { 'Cyan' }
      'failed'     { 'Red' }
      default      { 'Gray' }
    }
    Write-Host ('  {0,-11}' -f $Status) -ForegroundColor $color -NoNewline
    Write-Host $Text
  }

  function Write-Hint([string] $Text) {
    Write-Host ('             ' + $Text) -ForegroundColor DarkGray
  }

  function Test-Command([string] $Name) {
    [bool](Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue)
  }

  function Confirm-Yes([string] $Question) {
    if ($AutoYes) { Write-Hint "$Question yes (FLOAT_AI_YES=1)"; return $true }
    # A host that cannot ask (non-interactive) counts as "no", never as the default "yes".
    try { $answer = Read-Host ('             ' + $Question) -ErrorAction Stop } catch { return $false }
    return (-not $answer) -or ($answer.Trim() -match '^(y|yes)$')
  }

  function Update-SessionPath {
    $machine = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    $user = [Environment]::GetEnvironmentVariable('Path', 'User')
    $env:Path = (@($machine, $user) | Where-Object { $_ }) -join ';'
  }

  # Offers to install a winget package. Returns $true when it was installed.
  function Install-WithWinget([string] $Label, [string] $Id) {
    if (-not ($IsWin -and (Test-Command 'winget'))) { return $false }
    if (-not (Confirm-Yes "Install $Label with winget? [Y/n]")) { return $false }
    Write-Step 'installing' "$Label (winget install --id $Id -e --source winget)"
    & winget install --id $Id -e --source winget | Out-Host
    $code = $LASTEXITCODE
    Update-SessionPath
    if ($code -ne 0) { Write-Step 'failed' "winget exited with code $code"; return $false }
    return $true
  }

  function Get-PwshVersion {
    if (-not (Test-Command 'pwsh')) { return $null }
    $text = & pwsh -NoProfile -NonInteractive -Command '$PSVersionTable.PSVersion.ToString()' 2>$null
    if ($text -and ("$text" -match '^(\d+)\.(\d+)')) { return [version]"$($Matches[1]).$($Matches[2])" }
    return $null
  }

  Write-Host ''
  Write-Host 'float-ai installer' -ForegroundColor Cyan
  Write-Host ''

  # 1. git
  if (Test-Command 'git') {
    Write-Step 'ok' ((& git --version) -replace '^git version ', 'git ')
  } else {
    Write-Step 'missing' 'git'
    if ((Install-WithWinget 'Git' 'Git.Git') -and (Test-Command 'git')) {
      Write-Step 'ok' ((& git --version) -replace '^git version ', 'git ')
    } else {
      if ($IsWin) { Write-Hint 'Install it with: winget install --id Git.Git -e --source winget' }
      elseif ($IsMac) { Write-Hint 'Install it with: brew install git   (or: xcode-select --install)' }
      else { Write-Hint 'Install it with your package manager, for example: sudo apt install git' }
      Write-Hint 'Then run this installer again.'
      $script:FloatAiExitCode = 1; return
    }
  }

  # 2. PowerShell 7.5+
  $pwshVersion = Get-PwshVersion
  if ($pwshVersion -and $pwshVersion -ge $MinPwsh) {
    Write-Step 'ok' "PowerShell $pwshVersion (pwsh)"
  } else {
    if ($pwshVersion) { Write-Step 'missing' "PowerShell $MinPwsh or later (found $pwshVersion)" }
    else { Write-Step 'missing' "PowerShell $MinPwsh or later (pwsh)" }
    $installed = Install-WithWinget 'PowerShell' 'Microsoft.PowerShell'
    $pwshVersion = if ($installed) { Get-PwshVersion } else { $null }
    if ($pwshVersion -and $pwshVersion -ge $MinPwsh) {
      Write-Step 'ok' "PowerShell $pwshVersion (pwsh)"
    } else {
      if ($IsWin) { Write-Hint 'Install it with: winget install --id Microsoft.PowerShell -e --source winget' }
      elseif ($IsMac) { Write-Hint 'Install it with: brew install --cask powershell' }
      else { Write-Hint 'Install it: https://learn.microsoft.com/powershell/scripting/install/installing-powershell-on-linux' }
      Write-Hint 'Then open a new terminal and run this installer again.'
      $script:FloatAiExitCode = 1; return
    }
  }

  # 3. Claude Code (optional for the install itself)
  if (Test-Command 'claude') {
    Write-Step 'ok' 'Claude Code (claude)'
  } else {
    Write-Step 'warning' 'Claude Code (claude) was not found; float-ai sets it up, so install it too:'
    Write-Hint 'https://code.claude.com/docs/en/setup'
  }

  # 4. Clone or update
  $isClone = (Test-Path -LiteralPath (Join-Path $Dir '.git')) -and (Test-Path -LiteralPath (Join-Path $Dir 'float.ps1'))
  if ($isClone) {
    Write-Step 'updating' "$Dir (git pull --ff-only)"
    & git -C $Dir pull --ff-only --quiet
    if ($LASTEXITCODE -eq 0) {
      Write-Step 'ok' "float-ai is up to date in $Dir"
    } else {
      Write-Step 'warning' 'Could not update (local changes or no network?); keeping the current copy.'
    }
  } else {
    $notEmpty = (Test-Path -LiteralPath $Dir) -and [bool](Get-ChildItem -LiteralPath $Dir -Force -ErrorAction SilentlyContinue | Select-Object -First 1)
    if ($notEmpty) {
      Write-Step 'failed' "$Dir exists and is not a float-ai clone."
      Write-Hint 'Move it away, or choose another folder with FLOAT_AI_HOME, and run this installer again.'
      $script:FloatAiExitCode = 1; return
    }
    Write-Step 'cloning' "$Repo -> $Dir"
    & git clone --quiet $Repo $Dir
    if ($LASTEXITCODE -ne 0) {
      Write-Step 'failed' "git clone exited with code $LASTEXITCODE"
      $script:FloatAiExitCode = 1; return
    }
    Write-Step 'ok' "float-ai cloned into $Dir"
  }

  # 5. float-ai command and menu
  $script = Join-Path $Dir 'float.ps1'
  if ($SkipRun) {
    Write-Step 'skipped' 'float.ps1 (FLOAT_AI_SKIP_RUN=1)'
    Write-Host ''
    Write-Host "Done. Open the menu with: pwsh $script   (or float-ai, once linked)" -ForegroundColor Cyan
    $script:FloatAiExitCode = 0; return
  }

  & pwsh -NoProfile -File $script link
  $linkCode = $LASTEXITCODE
  $onPath = $false
  if ($linkCode -eq 0) {
    Write-Step 'ok' 'float-ai command added to PATH'
    $onPath = $true
  } elseif ($linkCode -eq 3) {
    Write-Step 'warning' 'float-ai command written, but its folder is not on your PATH (see the line above).'
  } else {
    Write-Step 'warning' "Could not add the float-ai command (float.ps1 link exited with code $linkCode)."
  }

  Write-Step 'opening' 'float-ai menu'
  & pwsh -NoProfile -File $script
  $menuCode = $LASTEXITCODE

  Write-Host ''
  if ($onPath) {
    Write-Host 'Done. Open the menu later with: float-ai   (in a new terminal)' -ForegroundColor Cyan
  } else {
    Write-Host "Done. Open the menu later with: pwsh $script   (or add the float-ai folder to your PATH)" -ForegroundColor Cyan
  }
  $script:FloatAiExitCode = $menuCode; return
}

if ($FloatAiFromFile) { exit $FloatAiExitCode }
$global:LASTEXITCODE = $FloatAiExitCode
Remove-Variable FloatAiFromFile, FloatAiExitCode -ErrorAction SilentlyContinue
