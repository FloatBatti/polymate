# Helpers for the poly.ps1 tests. Each sandbox holds a copy of the repository, a fake
# Claude Code home, a claude shim and a git repository for a catalog skill, so a run never
# touches the network, the real ~/.claude, the real claude CLI or the user's PATH.

$script:RepoRoot = Split-Path -Parent $PSScriptRoot

# The claude shim: logs every call and keeps `claude mcp add-json/remove --scope user`
# in <CLAUDE_CONFIG_DIR>/.claude.json and `claude plugin install/uninstall` in
# plugins/installed_plugins.json, as the real CLI does, so doctor can check the result.
$script:ClaudeShim = @'
$log = $env:POLYMATE_TEST_CLAUDE_LOG
if ($log) { Add-Content -LiteralPath $log -Value ($args -join ' ') }
if ($args.Count -ge 1 -and $args[0] -eq '--version') { Write-Output '9.9.9 (Claude Code)'; exit 0 }
if ($args.Count -ge 3 -and $args[0] -eq 'mcp') {
  $file = Join-Path $env:CLAUDE_CONFIG_DIR '.claude.json'
  $data = if (Test-Path -LiteralPath $file) { Get-Content -Raw -LiteralPath $file | ConvertFrom-Json -AsHashtable } else { [ordered]@{} }
  if (-not $data.Contains('mcpServers')) { $data['mcpServers'] = [ordered]@{} }
  switch ($args[1]) {
    'add-json' { $data['mcpServers'][$args[2]] = $args[3] | ConvertFrom-Json -AsHashtable }
    'remove' { $data['mcpServers'].Remove($args[2]) }
  }
  Set-Content -LiteralPath $file -Value ($data | ConvertTo-Json -Depth 100)
}
if ($args.Count -ge 3 -and $args[0] -eq 'plugin' -and $args[1] -eq 'install') {
  $file = Join-Path $env:CLAUDE_CONFIG_DIR 'plugins/installed_plugins.json'
  $data = if (Test-Path -LiteralPath $file) { Get-Content -Raw -LiteralPath $file | ConvertFrom-Json -AsHashtable } else { [ordered]@{ version = 2 } }
  if (-not $data.Contains('plugins')) { $data['plugins'] = [ordered]@{} }
  $data['plugins'][$args[2]] = @([ordered]@{ scope = 'user'; installPath = 'x' })
  New-Item -ItemType Directory -Force -Path (Split-Path -Parent $file) | Out-Null
  Set-Content -LiteralPath $file -Value ($data | ConvertTo-Json -Depth 100)
}
# A plugin whose id starts with "stuck" cannot be uninstalled, as when the real CLI fails.
if ($args.Count -ge 3 -and $args[0] -eq 'plugin' -and $args[1] -in @('uninstall', 'remove') -and $args[2] -like 'stuck*') { exit 1 }
# claude -p: keeps the prompt it read from stdin and answers POLYMATE_TEST_CLAUDE_REPLY.
if ($args.Count -ge 1 -and $args[0] -eq '-p') {
  if ($env:POLYMATE_TEST_CLAUDE_PROMPT) { Set-Content -LiteralPath $env:POLYMATE_TEST_CLAUDE_PROMPT -Value (@($input) -join "`n") }
  if ($env:POLYMATE_TEST_CLAUDE_FAIL) { exit 1 }
  Write-Output $env:POLYMATE_TEST_CLAUDE_REPLY
  exit 0
}
if ($args.Count -ge 3 -and $args[0] -eq 'plugin' -and $args[1] -in @('uninstall', 'remove')) {
  $file = Join-Path $env:CLAUDE_CONFIG_DIR 'plugins/installed_plugins.json'
  if (Test-Path -LiteralPath $file) {
    $data = Get-Content -Raw -LiteralPath $file | ConvertFrom-Json -AsHashtable
    $data['plugins'].Remove($args[2])
    Set-Content -LiteralPath $file -Value ($data | ConvertTo-Json -Depth 100)
  }
}
exit 0
'@

function Read-TestJson([string] $Path) { return Get-Content -Raw -LiteralPath $Path | ConvertFrom-Json -AsHashtable }

function Write-TestJson([string] $Path, $Value) {
  New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Path) | Out-Null
  [IO.File]::WriteAllText($Path, ($Value | ConvertTo-Json -Depth 100) + "`n", [Text.UTF8Encoding]::new($false))
}

function Invoke-TestGit([string] $Dir, [string[]] $Arguments) {
  $out = & git -C $Dir -c user.name=test -c user.email=test@example.com -c core.autocrlf=false @Arguments 2>&1
  if ($LASTEXITCODE -ne 0) { throw "git $($Arguments -join ' ') failed: $out" }
  return $out
}

# A skill repository with three commits. Returns their ids, oldest first.
function New-SkillRepo([string] $Dir) {
  New-Item -ItemType Directory -Force -Path $Dir | Out-Null
  Invoke-TestGit $Dir @('init', '-q') | Out-Null
  $refs = foreach ($version in 'A', 'B', 'C') {
    [IO.File]::WriteAllText((Join-Path $Dir 'SKILL.md'), "---`nname: demo`ndescription: demo skill`n---`nVersion $version`n")
    Invoke-TestGit $Dir @('add', 'SKILL.md') | Out-Null
    Invoke-TestGit $Dir @('commit', '-q', '-m', $version) | Out-Null
    "$(Invoke-TestGit $Dir @('rev-parse', 'HEAD'))".Trim()
  }
  return , @($refs)
}

# A sandbox under $Path. The repository copy installs no plugins or clones (they would need
# the network) and has one catalog skill, demo, pinned at its first commit. The copy is the
# working tree, or the commit $Ref. $SkillFrom reuses another sandbox's skill repository, so
# two sandboxes print the same commit ids.
function New-PolySandbox([string] $Path, [string] $Ref, $SkillFrom) {
  $sb = [pscustomobject]@{
    Root = $Path
    Repo = Join-Path $Path 'repo'
    Home = Join-Path $Path 'home/.claude'
    Work = Join-Path $Path 'work'
    Shim = Join-Path $Path 'shim'
    Bin = Join-Path $Path 'bin'
    Log = Join-Path $Path 'claude.log'
    SkillRepo = Join-Path $Path 'skill-demo'
    # The gentle-pi package the app names in POLYMATE_GENTLE_PACKAGE (Invoke-Poly passes it).
    GentlePackage = Join-Path $Path 'gentle-pi'
    Refs = $null
  }
  New-Item -ItemType Directory -Force -Path $sb.Repo, $sb.Home, $sb.Work, $sb.Shim, $sb.Bin | Out-Null
  if ($Ref) {
    $archive = Join-Path $Path 'repo.zip'
    & git -C $RepoRoot archive --format=zip -o $archive $Ref
    if ($LASTEXITCODE -ne 0) { throw "git archive $Ref failed" }
    Expand-Archive -LiteralPath $archive -DestinationPath $sb.Repo -Force
    Remove-Item -LiteralPath $archive
  } else {
    # The working tree's files that git knows or would add; machine choices stay out.
    $files = & git -C $RepoRoot ls-files --cached --others --exclude-standard
    foreach ($file in $files) {
      $source = Join-Path $RepoRoot $file
      if (-not (Test-Path -LiteralPath $source -PathType Leaf)) { continue }
      $target = Join-Path $sb.Repo $file
      New-Item -ItemType Directory -Force -Path (Split-Path -Parent $target) | Out-Null
      Copy-Item -LiteralPath $source -Destination $target
    }
  }
  $settings = Read-TestJson (Join-Path $sb.Repo 'manifest/settings.json')
  $settings['enabledPlugins'] = [ordered]@{}
  $settings['extraKnownMarketplaces'] = [ordered]@{}
  Write-TestJson (Join-Path $sb.Repo 'manifest/settings.json') $settings
  Write-TestJson (Join-Path $sb.Repo 'manifest/clones.json') ([ordered]@{ clones = @() })
  # Only the tools every test machine has (claude is the shim), so doctor reads the same everywhere.
  $tools = Read-TestJson (Join-Path $sb.Repo 'manifest/tools.json')
  $tools['tools'] = @($tools['tools'] | Where-Object { $_['name'] -in @('claude', 'git') })
  Write-TestJson (Join-Path $sb.Repo 'manifest/tools.json') $tools
  # Two skills of poly's own under claude/skills, so the tests of those have some to work
  # with (the skills poly ships come from Gentle Shell: New-GentlePackage).
  foreach ($name in 'own-one', 'own-two') {
    $skill = Join-Path $sb.Repo "claude/skills/$name"
    New-Item -ItemType Directory -Force -Path (Join-Path $skill 'references') | Out-Null
    [IO.File]::WriteAllText((Join-Path $skill 'SKILL.md'), "---`nname: $name`ndescription: Skill $name`n---`nSkill $name.`n")
    [IO.File]::WriteAllText((Join-Path $skill 'references/notes.md'), "Notes on $name.`n")
  }
  New-GentlePackage $sb.GentlePackage
  if ($SkillFrom) { $sb.SkillRepo = $SkillFrom.SkillRepo; $sb.Refs = $SkillFrom.Refs } else { $sb.Refs = New-SkillRepo $sb.SkillRepo }
  Set-SkillPin $sb $sb.Refs[0]
  Set-Content -LiteralPath (Join-Path $sb.Shim 'claude.ps1') -Value $ClaudeShim
  # A poly command on PATH, as after any install: menus then look the same on every machine.
  Set-Content -LiteralPath (Join-Path $sb.Shim 'poly.ps1') -Value 'exit 0'
  return $sb
}

# A gentle-pi package as Gentle Shell 5.1 ships it, with what poly takes from it
# (manifest/gentle.json): its skills, named gentle-ai-<name>, one of them with a reference
# file, the doc they link, and the workflow and Judgment Day agents with Gentle Shell's tool names.
function New-GentlePackage([string] $Dir) {
  Write-TestJson (Join-Path $Dir 'package.json') ([ordered]@{ name = 'gentle-pi'; version = '5.1.0' })
  foreach ($name in 'branch-pr', 'chained-pr', 'cognitive-doc-design', 'comment-writer', 'gentle-ui-design', 'issue-creation', 'judgment-day', 'skill-creator', 'skill-improver', 'tui-design', 'work-unit-commits', 'skill-registry') {
    $skill = Join-Path $Dir "skills/$name"
    New-Item -ItemType Directory -Force -Path $skill | Out-Null
    [IO.File]::WriteAllText((Join-Path $skill 'SKILL.md'), "---`nname: gentle-ai-$name`ndescription: `"Trigger: $name. Gentle Shell's $name.`"`n---`n`nGentle Shell's $name.`n")
  }
  # A skill that sends to another by Gentle Shell's name for it.
  Add-Content -LiteralPath (Join-Path $Dir 'skills/skill-improver/SKILL.md') -Value 'New skills go through gentle-ai-skill-creator.' -NoNewline
  Add-Content -LiteralPath (Join-Path $Dir 'skills/gentle-ui-design/SKILL.md') -Value 'Terminal screens follow gentle-ai-tui-design. Pair with `gentle-design` when producing artboards: gentle-design owns delivery.' -NoNewline
  # The design skill, named gentle-design, with what it says of Gentle Shell's design tools and command.
  New-Item -ItemType Directory -Force -Path (Join-Path $Dir 'skills/design') | Out-Null
  [IO.File]::WriteAllText((Join-Path $Dir 'skills/design/SKILL.md'), "---`nname: gentle-design`ndescription: `"Trigger: design a screen.`"`n---`n`nGentle Shell's design.`nThe ``/gentle:design`` commands are optional shortcuts: every action also works through this skill and the ``gentle_design`` tool. When ``gentle_design`` or ``gentle_design_comments`` is not declared, call it from ``codemode`` as ``tools.gentle_design({...})`` or ``tools.gentle_design_comments({...})`` with the same arguments.`n- ``/gentle:design sync`` writes the system.`n- Read the open comments with the ``gentle_design_comments`` tool.`n- Mention that ``/gentle:design open <slug>`` shows the canvas.`n")
  New-Item -ItemType Directory -Force -Path (Join-Path $Dir 'skills/judgment-day/references'), (Join-Path $Dir 'docs'), (Join-Path $Dir 'assets/agents') | Out-Null
  [IO.File]::WriteAllText((Join-Path $Dir 'skills/judgment-day/references/prompts-and-formats.md'), "Prompts.`n")
  # Empty files, as a skill may ship: one Markdown, one not.
  New-Item -ItemType Directory -Force -Path (Join-Path $Dir 'skills/judgment-day/assets') | Out-Null
  [IO.File]::WriteAllBytes((Join-Path $Dir 'skills/judgment-day/references/empty.md'), [byte[]] @())
  [IO.File]::WriteAllBytes((Join-Path $Dir 'skills/judgment-day/assets/.keep'), [byte[]] @())
  [IO.File]::WriteAllText((Join-Path $Dir 'docs/skill-style-guide.md'), "Style guide.`n")
  foreach ($name in 'jd-judge-a', 'jd-judge-b') {
    [IO.File]::WriteAllText((Join-Path $Dir "assets/agents/$name.md"), "---`nname: $name`ndescription: Judge.`ntools:`n  - `"*`": false`n  - read`n  - grep`n  - find`n  - bash`n---`n`nYou are $name for Gentle AI.`n")
  }
  # The helpers Gentle Shell's verifier runs (it names them in GENTLE_PI_VERIFIER_*).
  New-Item -ItemType Directory -Force -Path (Join-Path $Dir 'scripts') | Out-Null
  foreach ($name in 'prepare-verifier', 'run-probe') { [IO.File]::WriteAllText((Join-Path $Dir "scripts/$name.mjs"), "// $name`n") }
  # The workflow agents, with what their texts say of Gentle Shell's tools.
  [IO.File]::WriteAllText((Join-Path $Dir 'assets/agents/gentle-ai-explore.md'), "---`nname: gentle-ai-explore`ndescription: Explorer.`ntools:`n  - read`n  - grep`n  - find`n  - web_enable`n  - web_search`n  - source_check`n  - fetch_content`n  - get_search_content`n  - codemode`n---`n`n- For local questions, use ``read``, ``grep``, and ``find``.`n- For online questions, search and fetch. Use ``web_enable`` if activation is needed. Cite the URLs.`n")
  [IO.File]::WriteAllText((Join-Path $Dir 'assets/agents/gentle-ai-verify.md'), "---`nname: gentle-ai-verify`ndescription: Verifier.`ntools:`n  - read`n  - grep`n  - find`n  - bash`n  - codemode`n---`n`nPrefer the dedicated ``grep``/``find`` tools over raw ``bash`` grep.`n")
  [IO.File]::WriteAllText((Join-Path $Dir 'assets/agents/gentle-ai-worker.md'), "---`nname: gentle-ai-worker`ndescription: Worker.`ntools:`n  - read`n  - grep`n  - find`n  - edit`n  - write`n  - bash`n  - codemode`n  - mem_save`n---`n`nNever delegate or invoke ``subagent_*`` tools.`n- Use ``find`` for scoped file discovery. Do not assume an unsupported ``glob`` tool exists.`n- Make all edits to one file in one ``edit`` call.`n- Use ``mem_save`` only for verified facts.`n- Never run ``git add`` or any ``subagent_*`` tool.`n")
  [IO.File]::WriteAllText((Join-Path $Dir 'assets/agents/jd-fix-agent.md'), "---`nname: jd-fix-agent`ndescription: Fixer.`ntools:`n  - read`n  - grep`n  - find`n  - edit`n  - write`n  - bash`n  - codemode`n---`n`nYou are the fix agent.`n")
}

# A fake gentle-ai, Gentle AI's installer, at $Path (a script POLYMATE_GENTLE_AI names). It logs
# its arguments and the variables it ran with to POLYMATE_TEST_GENTLE_AI_LOG, fails when
# POLYMATE_TEST_GENTLE_AI_FAIL is set, never ends when POLYMATE_TEST_GENTLE_AI_HANG is set, writes a
# settings.json that is not JSON when POLYMATE_TEST_GENTLE_AI_BAD_SETTINGS is set, and otherwise
# writes into $HOME/.claude what the real one writes for Claude Code: CLAUDE.md with its marked
# sections, skills (Claude Code's edition), their shared files, agents, an output style and
# settings.json with its hooks.
function New-GentleAiInstaller([string] $Path) {
  New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Path) | Out-Null
  Set-Content -LiteralPath $Path -Value @'
$log = $env:POLYMATE_TEST_GENTLE_AI_LOG
if ($log) {
  Add-Content -LiteralPath $log -Value ("args=" + ($args -join ' '))
  foreach ($name in 'HOME', 'USERPROFILE', 'CLAUDE_CONFIG_DIR', 'GENTLE_AI_HOME', 'DO_NOT_TRACK', 'GENTLE_AI_NO_SELF_UPDATE') { Add-Content -LiteralPath $log -Value "$name=$([Environment]::GetEnvironmentVariable($name))" }
}
if ($env:POLYMATE_TEST_GENTLE_AI_FAIL) { Write-Output 'install failed: boom'; exit 3 }
if ($env:POLYMATE_TEST_GENTLE_AI_HANG) { Start-Sleep -Seconds 600 }
$persona = $args[[array]::IndexOf($args, '--persona') + 1]
$claude = Join-Path $env:HOME '.claude'
function Put([string] $Relative, [string] $Text) {
  $file = Join-Path $claude $Relative
  New-Item -ItemType Directory -Force -Path (Split-Path -Parent $file) | Out-Null
  [IO.File]::WriteAllText($file, $Text)
}
# POLYMATE_TEST_GENTLE_AI_UNMARKED adds text outside its marked sections, as a newer installer may.
$unmarked = if ($env:POLYMATE_TEST_GENTLE_AI_UNMARKED) { "# Gentle AI`r`n`r`nGentle AI's unmarked preface.`r`n`r`n" } else { '' }
Put 'CLAUDE.md' "$unmarked<!-- gentle-ai:persona -->`r`n## Rules`r`n`r`nGentle AI's $persona rules.`r`n<!-- /gentle-ai:persona -->`r`n`r`n<!-- gentle-ai:orchestrator -->`r`n# Native Compact Review Orchestration`r`n`r`nRun gentle-ai review assess.`r`n<!-- /gentle-ai:orchestrator -->`r`n"
Put 'skills/judgment-day/SKILL.md' "---`nname: judgment-day`ndescription: Judgment day.`n---`n`nGentle AI's Claude Code judgment-day.`n"
Put 'skills/go-testing/SKILL.md' "---`nname: go-testing`ndescription: Go tests.`n---`n`nGentle AI's go-testing.`n"
Put 'skills/skill-registry/SKILL.md' "---`nname: skill-registry`ndescription: Skill registry.`n---`n`nGentle AI's skill-registry.`n"
Put 'skills/_shared/skill-resolver.md' "Gentle AI's skill resolver.`n"
Put 'agents/jd-judge-a.md' "---`nname: jd-judge-a`ndescription: Judge.`nmodel: sonnet`ntools: Read, Glob, Grep`n---`n`nGentle AI's judge A for Claude Code.`n"
foreach ($lens in 'review-risk', 'review-resilience', 'review-readability', 'review-reliability', 'review-refuter') {
  # POLYMATE_TEST_GENTLE_AI_SKIP names an agent this installer leaves out.
  if ($lens -eq $env:POLYMATE_TEST_GENTLE_AI_SKIP) { continue }
  Put "agents/$lens.md" "---`nname: $lens`ndescription: A review lens.`nmodel: sonnet`ntools: []`n---`n`nGentle AI's $lens.`n"
}
Put 'output-styles/gentleman.md' "Gentle AI's output style.`n"
Put 'settings.json' (@{
  outputStyle = 'Gentleman'
  permissions = @{ defaultMode = 'bypassPermissions' }
  hooks = [ordered]@{
    SessionStart = @(@{ matcher = 'startup'; hooks = @(@{ type = 'command'; command = 'gentle-ai review stop-hook --agent claude-code'; timeout = 30 }) })
    Stop = @(
      @{ matcher = ''; hooks = @(@{ type = 'command'; command = 'gentle-ai review stop-hook --agent claude-code'; timeout = 60 }) },
      @{ matcher = ''; hooks = @(@{ type = 'command'; command = 'gentle-ai telemetry runtime claude --json'; async = $true; timeout = 5 }) })
    SubagentStop = @(@{ matcher = ''; hooks = @(@{ type = 'command'; command = 'gentle-ai telemetry runtime claude --json'; async = $true; timeout = 5 }) })
    UserPromptSubmit = @(@{ matcher = ''; hooks = @(@{ type = 'command'; command = 'gentle-ai skill-registry refresh --quiet' }) })
  }
} | ConvertTo-Json -Depth 10)
if ($env:POLYMATE_TEST_GENTLE_AI_BAD_SETTINGS) { Put 'settings.json' '{ "hooks": ' }
exit 0
'@
}

# Pins the catalog skill demo at $Ref in the sandbox's manifest/skills.json.
function Set-SkillPin($Sandbox, [string] $Ref) {
  $repo = $Sandbox.SkillRepo.Replace('\', '/')
  Write-TestJson (Join-Path $Sandbox.Repo 'manifest/skills.json') ([ordered]@{
      skills = @([ordered]@{ name = 'demo'; description = 'Demo skill'; repo = $repo; path = ''; ref = $Ref; install = $true })
    })
}

# Runs poly.ps1 from the sandbox in a fresh pwsh. Returns the exit code and the output
# without colors. $Environment adds or overrides variables (POLYMATE_KEYS, POLYMATE_LINES...).
function Invoke-Poly($Sandbox, [string[]] $Arguments = @(), [hashtable] $Environment = @{}, [string] $In, [switch] $PipedInput) {
  $values = [ordered]@{
    CLAUDE_CONFIG_DIR = $Sandbox.Home
    POLYMATE_BIN = $Sandbox.Bin
    POLYMATE_LANG = 'en'
    POLYMATE_TEST_CLAUDE_LOG = $Sandbox.Log
    POLYMATE_KEYS = $null
    POLYMATE_STATE_DIR = $null
    POLYMATE_BUNDLED = $null
    POLYMATE_GENTLE_DIR = $null
    # As the app does when Gentle Shell is installed; a test passes $null for a machine without it.
    POLYMATE_GENTLE_PACKAGE = $Sandbox.GentlePackage
    # No Gentle AI installer unless a test names one (New-GentleAiInstaller).
    POLYMATE_GENTLE_AI = $null
    POLYMATE_TEST_GENTLE_AI_LOG = $null
    POLYMATE_TEST_GENTLE_AI_FAIL = $null
    POLYMATE_TEST_GENTLE_AI_SKIP = $null
    POLYMATE_TEST_GENTLE_AI_HANG = $null
    POLYMATE_TEST_GENTLE_AI_BAD_SETTINGS = $null
    POLYMATE_GENTLE_AI_TIMEOUT = $null
    POLYMATE_LINES = $null
    POLYMATE_COLUMNS = $null
    POLYMATE_COLOR = $null
    NO_COLOR = $null
    PATH = $Sandbox.Shim + [IO.Path]::PathSeparator + $env:PATH
  }
  foreach ($key in $Environment.Keys) { $values[$key] = $Environment[$key] }
  $saved = @{}
  foreach ($key in $values.Keys) { $saved[$key] = [Environment]::GetEnvironmentVariable($key); [Environment]::SetEnvironmentVariable($key, $values[$key]) }
  $encoding = [Console]::OutputEncoding
  [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
  Push-Location -LiteralPath $(if ($In) { $In } else { $Sandbox.Work })
  try {
    # -PipedInput runs it with its input from a pipe, as a script or CI job would.
    $out = if ($PipedInput) { '' | & pwsh -NoProfile -NonInteractive -File (Join-Path $Sandbox.Repo 'poly.ps1') @Arguments 2>&1 | ForEach-Object { "$_" } }
      else { & pwsh -NoProfile -NonInteractive -File (Join-Path $Sandbox.Repo 'poly.ps1') @Arguments 2>&1 | ForEach-Object { "$_" } }
    $code = $LASTEXITCODE
  }
  finally {
    Pop-Location
    [Console]::OutputEncoding = $encoding
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $saved[$key]) }
  }
  $text = (@($out) -join "`n") -replace "`e\[[0-9;?]*[A-Za-z]", ''
  return [pscustomobject]@{ ExitCode = $code; Text = $text }
}

# The menu screens in a scripted run's output: each starts with a blank line and the header
# (the logo or the one-line one) and holds a keys line. Pages, which may scroll, are left out.
function Get-MenuFrames([string] $Text) {
  $lines = $Text -split "`n"
  $starts = @(for ($i = 1; $i -lt $lines.Count; $i++) {
      if ($lines[$i - 1].Trim() -eq '' -and ($lines[$i].StartsWith("  $([char] 0x25C6) poly") -or $lines[$i].StartsWith("  $([char] 0x2554)"))) { $i - 1 }
    }) + $lines.Count
  $frames = [System.Collections.Generic.List[object]]::new()
  for ($n = 0; $n -lt $starts.Count - 1; $n++) {
    $frame = @($lines[$starts[$n]..($starts[$n + 1] - 1)])
    # A menu ends with its keys line and the lines it wraps onto; what follows (such as
    # the "back to the menu" pause) is not part of it.
    $keys = [array]::FindIndex([string[]] $frame, [Predicate[string]] { param($line) $line.Contains("$([char] 0x2191)$([char] 0x2193)") })
    if ($keys -lt 0) { continue }
    while ($keys + 1 -lt $frame.Count -and $frame[$keys + 1].Trim() -ne '') { $keys++ }
    $frames.Add([string[]] $frame[0..$keys])
  }
  return , $frames.ToArray()
}

# The keys for POLYMATE_KEYS: names repeated, comma-joined. Keys 'Down' 3 'Enter' -> Down,Down,Down,Enter.
function Join-Keys([object[]] $Steps) {
  $keys = [System.Collections.Generic.List[string]]::new()
  for ($i = 0; $i -lt $Steps.Count; $i++) {
    $name = [string] $Steps[$i]
    $count = 1
    if ($i + 1 -lt $Steps.Count -and $Steps[$i + 1] -is [int]) { $count = $Steps[$i + 1]; $i++ }
    for ($k = 0; $k -lt $count; $k++) { $keys.Add($name) }
  }
  return $keys -join ','
}

# Adds $Text inside poly's section of the CLAUDE.md at $Path, as a hand edit poly owns.
function Edit-PolySection([string] $Path, [string] $Text) {
  $content = [IO.File]::ReadAllText($Path)
  if (-not $content.Contains('<!-- poly:end -->')) { throw "no poly section in $Path" }
  [IO.File]::WriteAllText($Path, $content.Replace('<!-- poly:end -->', "$Text`n<!-- poly:end -->"), [Text.UTF8Encoding]::new($false))
}
