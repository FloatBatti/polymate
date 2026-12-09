#Requires -Version 7.5
#Requires -Modules @{ ModuleName = 'Pester'; ModuleVersion = '5.5.0' }
# Tests for poly.ps1. Each block runs the script in a fresh pwsh against a sandbox:
# a copy of the repository, a fake Claude Code home and a claude shim (see TestHelpers.ps1).
# Run them with: Invoke-Pester tests

BeforeAll {
  . (Join-Path $PSScriptRoot 'TestHelpers.ps1')
  $script:Arrow = [string] [char] 0x2192
  $script:Check = [string] [char] 0x2713
}

Describe 'the manifest, for the app that runs Claude Code headless' {
  It 'lists no Claude Code mod: polymate does not show their panes' {
    $settings = Read-TestJson (Join-Path $RepoRoot 'manifest/settings.json')
    $mods = 'filetree', 'skins', 'reflect-mod', 'next-steps', 'recording-mode', 'flightdeck', 'blast-radius', 'replay-theater', 'secret-box', 'inventory', 'prompt-polish'
    $plugins = @($settings['enabledPlugins'].Keys)
    @($plugins | Where-Object { $mods -contains $_.Split('@')[0] }) | Should -BeNullOrEmpty
    @(@($settings['pluginConfigs'].Keys) | Where-Object { $mods -contains $_.Split('@')[0] }) | Should -BeNullOrEmpty
    # Every marketplace it adds serves a plugin it lists.
    $used = @($plugins | ForEach-Object { $_.Split('@')[1] })
    @(@($settings['extraKnownMarketplaces'].Keys) | Where-Object { $used -notcontains $_ }) | Should -BeNullOrEmpty
    @((Read-TestJson (Join-Path $RepoRoot 'manifest/clones.json'))['clones']) | Should -BeNullOrEmpty
    Join-Path $RepoRoot 'mods' | Should -Not -Exist
  }
}

Describe 'install and doctor, global scope' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'global')
    $install = Invoke-Poly $sb @('install', '-SkipPlugins')
  }

  It 'installs without errors' {
    $install.ExitCode | Should -Be 0
  }

  It 'copies the files under claude/ into the Claude Code home' {
    Join-Path $sb.Home 'CLAUDE.md' | Should -Exist
    Join-Path $sb.Home 'skills/own-one/SKILL.md' | Should -Exist
  }

  It 'installs a catalog skill at its pinned commit, with its source marker' {
    $marker = Read-TestJson (Join-Path $sb.Home 'skills/demo/.poly-source.json')
    $marker['ref'] | Should -Be $sb.Refs[0]
    Get-Content -Raw (Join-Path $sb.Home 'skills/demo/SKILL.md') | Should -Match 'Version A'
  }

  It 'adds the MCP servers through claude mcp add-json' {
    Get-Content $sb.Log | Should -Contain 'mcp add-json engram {"args":["mcp","--tools=agent"],"command":"engram"} --scope user'
    (Read-TestJson (Join-Path $sb.Home '.claude.json'))['mcpServers'].Keys | Should -Contain 'codegraph'
  }

  It 'leaves nothing for doctor to report' {
    (Invoke-Poly $sb @('doctor', '-Offline')).ExitCode | Should -Be 0
  }

  It 'changes nothing when it runs again' {
    $again = Invoke-Poly $sb @('install', '-SkipPlugins')
    $again.ExitCode | Should -Be 0
    $again.Text | Should -Not -Match ([regex]::Escape($Arrow))
  }

  It 'makes doctor report a file edited by hand, and exit 1' {
    Edit-PolySection (Join-Path $sb.Home 'CLAUDE.md') 'edited by hand'
    $doctor = Invoke-Poly $sb @('doctor', '-Offline')
    $doctor.ExitCode | Should -Be 1
    $doctor.Text | Should -Match 'CLAUDE\.md'
  }

  It 'puts the edited file back, with a backup' {
    (Invoke-Poly $sb @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    Get-Content -Raw (Join-Path $sb.Home 'CLAUDE.md') | Should -Not -Match 'edited by hand'
    @(Get-ChildItem -Recurse -Force -Filter 'CLAUDE.md' (Join-Path $sb.Home 'backups')) | Where-Object { (Get-Content -Raw $_.FullName) -match 'edited by hand' } | Should -Not -BeNullOrEmpty
    (Invoke-Poly $sb @('doctor', '-Offline')).ExitCode | Should -Be 0
  }
}

Describe "CLAUDE.md: poly's own section" {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'section')
    $file = Join-Path $sb.Home 'CLAUDE.md'
    $repoFile = Join-Path $sb.Repo 'claude/CLAUDE.md'
    $heading = '## Engram memory'
    function Get-Count([string] $Text, [string] $Part) { return ([regex]::Matches($Text, [regex]::Escape($Part))).Count }
    # The user's own CLAUDE.md, there before poly's first install.
    Set-Content -LiteralPath $file -Value "# My rules`nAlways use tabs." -NoNewline
    $first = Invoke-Poly $sb @('install', '-SkipPlugins')
  }

  It "puts its section on top of a CLAUDE.md the user already had, and keeps the user's text below" {
    $first.ExitCode | Should -Be 0 -Because $first.Text
    $text = Get-Content -Raw $file
    $text | Should -Match '^<!-- poly:start -->'
    (Get-Count $text '<!-- poly:start -->') | Should -Be 1
    (Get-Count $text '<!-- poly:end -->') | Should -Be 1
    (Get-Count $text $heading) | Should -Be 1
    $text.IndexOf('Always use tabs.') | Should -BeGreaterThan $text.IndexOf('<!-- poly:end -->')
    @(Get-ChildItem -Recurse -Force -Filter 'CLAUDE.md' (Join-Path $sb.Home 'backups') | Where-Object { (Get-Content -Raw $_.FullName) -ceq "# My rules`nAlways use tabs." }) | Should -Not -BeNullOrEmpty
    (Invoke-Poly $sb @('doctor', '-Offline')).ExitCode | Should -Be 0
  }

  It 'leaves text the user adds outside its section, and doctor reports nothing' {
    Add-Content -LiteralPath $file -Value 'Prefer small functions.'
    (Invoke-Poly $sb @('doctor', '-Offline')).ExitCode | Should -Be 0
    $run = Invoke-Poly $sb @('install', '-SkipPlugins')
    $run.Text | Should -Not -Match 'copy CLAUDE\.md'
    Get-Content -Raw $file | Should -Match 'Prefer small functions\.'
  }

  It 'puts its section back after an edit inside it, and keeps the rest' {
    Edit-PolySection $file 'edited inside'
    $doctor = Invoke-Poly $sb @('doctor', '-Offline')
    $doctor.ExitCode | Should -Be 1
    $doctor.Text | Should -Match 'differs: CLAUDE\.md'
    (Invoke-Poly $sb @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    $text = Get-Content -Raw $file
    $text | Should -Not -Match 'edited inside'
    $text | Should -Match 'Always use tabs\.'
    $text | Should -Match 'Prefer small functions\.'
  }

  It 'brings back only its section on export, never the text outside it' {
    Edit-PolySection $file 'a rule for the repository'
    (Invoke-Poly $sb @('export')).ExitCode | Should -Be 0
    $repo = Get-Content -Raw $repoFile
    $repo | Should -Match 'a rule for the repository'
    $repo | Should -Not -Match 'Always use tabs|Prefer small functions|poly:start|poly:end|float:start|float:end'
    (Get-Count $repo $heading) | Should -Be 1
    (Invoke-Poly $sb @('doctor', '-Offline')).ExitCode | Should -Be 0
  }

  It 'turns a CLAUDE.md an older poly wrote whole into its section, without a second copy' {
    $other = New-PolySandbox (Join-Path $TestDrive 'section-old')
    $old = Join-Path $other.Home 'CLAUDE.md'
    Copy-Item -LiteralPath (Join-Path $other.Repo 'claude/CLAUDE.md') -Destination $old
    Add-Content -LiteralPath $old -Value 'A rule added by hand.'
    $preview = Invoke-Poly $other @('install', '-SkipPlugins', '-DryRun')
    $preview.Text | Should -Match 'CLAUDE\.md was written whole by an older poly'
    # A preview names the file the copy would be, and writes nothing there.
    $preview.Text -match 'the backup at (\S+?CLAUDE(?:-\d+)?\.md)' | Should -BeTrue -Because $preview.Text
    $Matches[1] | Should -Not -Exist
    Get-Content -Raw $old | Should -Match 'A rule added by hand'
    $run = Invoke-Poly $other @('install', '-SkipPlugins')
    $run.ExitCode | Should -Be 0
    $run.Text | Should -Match 'CLAUDE\.md was written whole by an older poly'
    @(Get-ChildItem -Recurse -Force -Filter 'CLAUDE.md' (Join-Path $other.Home 'backups') | Where-Object { (Get-Content -Raw $_.FullName) -match 'A rule added by hand' }) | Should -Not -BeNullOrEmpty
    # The warning names the backup file itself, not only its folder.
    $run.Text -match 'the backup at (\S+?CLAUDE(?:-\d+)?\.md)' | Should -BeTrue -Because $run.Text
    Get-Content -Raw $Matches[1] | Should -Match 'A rule added by hand'
    $text = Get-Content -Raw $old
    $text | Should -Not -Match 'A rule added by hand'
    $text | Should -Match '^<!-- poly:start -->'
    (Get-Count $text $heading) | Should -Be 1
    $text.TrimEnd() | Should -Match '<!-- poly:end -->$'
  }

  It 'leaves a CLAUDE.md with broken section marks as it is, and says so' {
    Add-Content -LiteralPath $file -Value '<!-- poly:start -->'
    $before = Get-Content -Raw $file
    $run = Invoke-Poly $sb @('install', '-SkipPlugins')
    $run.Text | Should -Match 'CLAUDE\.md: poly.s section marks are broken'
    Get-Content -Raw $file | Should -BeExactly $before
    $doctor = Invoke-Poly $sb @('doctor', '-Offline')
    $doctor.ExitCode | Should -Be 1
    $doctor.Text | Should -Match 'CLAUDE\.md: poly.s section marks are broken'
    (Invoke-Poly $sb @('export')).Text | Should -Match 'CLAUDE\.md: poly.s section marks are broken'
  }
}

Describe 'install -DryRun' {
  It 'shows the changes and makes none' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'dry')
    $run = Invoke-Poly $sb @('install', '-DryRun', '-SkipPlugins')
    $run.ExitCode | Should -Be 0
    $run.Text | Should -Match 'would install skill demo'
    Join-Path $sb.Home 'CLAUDE.md' | Should -Not -Exist
    $sb.Log | Should -Not -Exist
  }
}

Describe 'project scope' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'project')
    $project = Join-Path $TestDrive 'project/app'
    New-Item -ItemType Directory -Force -Path $project | Out-Null
    Invoke-TestGit $project @('init', '-q') | Out-Null
    $install = Invoke-Poly $sb @('install', '-SkipPlugins', '-Project', $project)
  }

  It 'installs into the project and leaves the global setup alone' {
    $install.ExitCode | Should -Be 0
    Join-Path $project '.claude/skills/demo/SKILL.md' | Should -Exist
    Join-Path $sb.Home 'CLAUDE.md' | Should -Not -Exist
  }

  It 'writes the MCP servers to the project .mcp.json, without calling claude' {
    (Read-TestJson (Join-Path $project '.mcp.json'))['mcpServers'].Keys | Should -Contain 'engram'
    $sb.Log | Should -Not -Exist
  }

  It 'keeps the machine-only files out of git' {
    foreach ($file in '.claude/settings.local.json', '.claude/poly.local.json') {
      & git -C $project check-ignore -q --no-index $file
      $LASTEXITCODE | Should -Be 0 -Because "$file must be ignored"
    }
  }

  It 'refuses the home folder as a project' {
    $run = Invoke-Poly $sb @('install', '-SkipPlugins', '-Project', (Split-Path -Parent $sb.Home))
    $run.ExitCode | Should -Not -Be 0
    $run.Text | Should -Match 'home folder'
  }
}

Describe 'skills: updates kept per machine' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'skills')
    $manifest = Join-Path $sb.Repo 'manifest/skills.json'
    $local = Join-Path $sb.Repo 'poly.local.json'
    $A, $B, $C = $sb.Refs
  }

  It 'shows a selected skill that is not installed yet' {
    $run = Invoke-Poly $sb @('skills')
    $run.ExitCode | Should -Be 0
    $run.Text | Should -Match 'demo\s+not installed'
  }

  It 'installs the newest commit and keeps it in poly.local.json, not in the manifest' {
    $before = Get-FileHash $manifest
    $run = Invoke-Poly $sb @('skills', 'demo')
    $run.ExitCode | Should -Be 0
    (Read-TestJson (Join-Path $sb.Home 'skills/demo/.poly-source.json'))['ref'] | Should -Be $C
    $pin = (Read-TestJson $local)['skillRefs']['demo']
    $pin['ref'] | Should -Be $C
    $pin['base'] | Should -Be $A
    (Get-FileHash $manifest).Hash | Should -Be $before.Hash
  }

  It 'is honored by install, doctor and the skills view' {
    (Invoke-Poly $sb @('install', '-DryRun', '-SkipPlugins')).Text | Should -Not -Match 'would install skill demo'
    (Invoke-Poly $sb @('doctor', '-Offline')).Text | Should -Not -Match 'skill demo: outdated'
    (Invoke-Poly $sb @('skills')).Text | Should -Match 'the latest \(updated on this machine\)'
  }

  It 'gives way when poly pins another commit, and can keep the newer one' {
    Set-SkillPin $sb $B
    (Invoke-Poly $sb @('skills')).Text | Should -Match 'the latest, but install would change it to'
    (Invoke-Poly $sb @('install', '-DryRun', '-SkipPlugins')).Text | Should -Match 'would install skill demo'
    (Invoke-Poly $sb @('skills', 'demo')).ExitCode | Should -Be 0
    $pin = (Read-TestJson $local)['skillRefs']['demo']
    $pin['ref'] | Should -Be $C
    $pin['base'] | Should -Be $B
    (Invoke-Poly $sb @('install', '-DryRun', '-SkipPlugins')).Text | Should -Not -Match 'would install skill demo'
  }

  It 'saves the pin under the catalog name, whatever the case typed' {
    Set-SkillPin $sb $A
    Write-TestJson $local ([ordered]@{ skillRefs = [ordered]@{ Demo = [ordered]@{ ref = $C; base = $A } } })
    (Invoke-Poly $sb @('skills', 'DEMO')).ExitCode | Should -Be 0
    @((Read-TestJson $local)['skillRefs'].Keys) | Should -Be @('demo')
  }

  It 'survives a hand-broken skillRefs' {
    Write-TestJson $local ([ordered]@{ skillRefs = 'oops' })
    (Invoke-Poly $sb @('skills', 'demo')).ExitCode | Should -Be 0
    (Read-TestJson $local)['skillRefs']['demo']['ref'] | Should -Be $C
  }

  It 'ignores a pin that is not a commit id' {
    Write-TestJson $local ([ordered]@{ skillRefs = [ordered]@{ demo = [ordered]@{ ref = 'main'; base = $A } } })
    (Invoke-Poly $sb @('install', '-DryRun', '-SkipPlugins')).ExitCode | Should -Be 0
    (Invoke-Poly $sb @('list', '-Offline')).ExitCode | Should -Be 0
  }

  It 'fails for a skill the catalog does not have' {
    $run = Invoke-Poly $sb @('skills', 'nope')
    $run.ExitCode | Should -Be 1
    $run.Text | Should -Match 'not a skill in manifest/skills.json'
  }

  It 'keeps a project''s update in the project, out of git' {
    $project = Join-Path $TestDrive 'skills/app'
    New-Item -ItemType Directory -Force -Path $project | Out-Null
    Invoke-TestGit $project @('init', '-q') | Out-Null
    Remove-Item -LiteralPath $local
    (Invoke-Poly $sb @('skills', 'demo', '-Project', $project)).ExitCode | Should -Be 0
    (Read-TestJson (Join-Path $project '.claude/poly.local.json'))['skillRefs']['demo']['ref'] | Should -Be $C
    & git -C $project check-ignore -q --no-index '.claude/poly.local.json'
    $LASTEXITCODE | Should -Be 0
    $local | Should -Not -Exist
  }
}

Describe 'menus fit the window' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'menus')
    # Enough plugins for the plugins step to scroll; setup only lists them.
    $settingsPath = Join-Path $sb.Repo 'manifest/settings.json'
    $settings = Read-TestJson $settingsPath
    foreach ($n in 1..16) { $settings['enabledPlugins']["plugin-$n@market-$n"] = $true }
    Write-TestJson $settingsPath $settings
    # Through setup: the first steps, then down every list, then back out.
    $walk = Join-Keys @('Enter', 3, 'Down', 12, 'Enter', 'Down', 12, 'Enter', 'Down', 30, 'Enter', 'Down', 15, 'Escape', 12)
  }

  It 'keeps every setup screen within <lines> lines and <columns> columns (<language>)' -TestCases @(
    @{ lines = 24; columns = 80; language = 'en' }
    @{ lines = 24; columns = 80; language = 'es' }
    @{ lines = 24; columns = 40; language = 'es' }
    @{ lines = 20; columns = 50; language = 'en' }
    @{ lines = 30; columns = 100; language = 'es' }
  ) {
    $run = Invoke-Poly $sb -Environment @{ POLYMATE_KEYS = $walk; POLYMATE_LINES = "$lines"; POLYMATE_COLUMNS = "$columns"; POLYMATE_LANG = $language }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $frames = Get-MenuFrames $run.Text
    $frames.Count | Should -BeGreaterThan 40
    foreach ($frame in $frames) {
      $frame.Count | Should -BeLessOrEqual ($lines - 1) -Because ($frame -join "`n")
      ($frame | Measure-Object -Property Length -Maximum).Maximum | Should -BeLessOrEqual $columns -Because ($frame -join "`n")
    }
  }

  It 'shows most of the main menu in 24 lines and all of it, with the logo, in 31' {
    $short = Get-MenuFrames (Invoke-Poly $sb -Environment @{ POLYMATE_KEYS = 'Escape'; POLYMATE_LINES = '24'; POLYMATE_COLUMNS = '80' }).Text
    $short[0].Count | Should -BeLessOrEqual 23
    ($short[0] -join "`n") | Should -Match 'Update skills'
    $tall = Get-MenuFrames (Invoke-Poly $sb -Environment @{ POLYMATE_KEYS = 'Escape'; POLYMATE_LINES = '31'; POLYMATE_COLUMNS = '100' }).Text
    ($tall[0] -join "`n") | Should -Match ([regex]::Escape([string] [char] 0x2554))
    ($tall[0] -join "`n") | Should -Match ([regex]::Escape([string] [char] 0x2588))
    ($tall[0] -join "`n") | Should -Match 'Quit'
    ($tall[0] -join "`n") | Should -Not -Match '\d+ more'
  }

  It 'speaks Spanish with POLYMATE_LANG=es' {
    (Invoke-Poly $sb -Environment @{ POLYMATE_KEYS = 'Escape'; POLYMATE_LANG = 'es' }).Text | Should -Match 'Qué quieres hacer'
  }

  It 'saves setup choices and keeps the language, skill updates and install record already saved' {
    $local = Join-Path $sb.Repo 'poly.local.json'
    Write-TestJson $local ([ordered]@{
        language = 'es'
        skillRefs = [ordered]@{ demo = [ordered]@{ ref = $sb.Refs[2]; base = $sb.Refs[0] } }
        installed = [ordered]@{ plugins = @('p@m'); mcp = @('engram') }
      })
    # Setup, through its eight steps, then "Save only" on the summary.
    $keys = Join-Keys @('Enter', 9, 'Down', 2, 'Enter', 'Enter', 'Escape', 2)
    $run = Invoke-Poly $sb -Environment @{ POLYMATE_KEYS = $keys; POLYMATE_LINES = '40'; POLYMATE_COLUMNS = '100' }
    $run.Text | Should -Match 'Saved your choices'
    $saved = Read-TestJson $local
    @($saved.Keys) | Should -Contain 'persona'
    @($saved.Keys) | Should -Contain 'skills'
    $saved['language'] | Should -Be 'es'
    $saved['skillRefs']['demo']['ref'] | Should -Be $sb.Refs[2]
    @($saved['installed']['plugins']) | Should -Be @('p@m')
  }
}

Describe 'the console: header, update stars, live install and its summary' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'look')
    $cache = Join-Path $sb.Repo 'poly.cache.json'
    $star = [string] [char] 0x2605
    function Get-MainFrame { return (Get-MenuFrames (Invoke-Poly $sb -Environment @{ POLYMATE_KEYS = 'Escape'; POLYMATE_LINES = '31'; POLYMATE_COLUMNS = '100' }).Text)[0] -join "`n" }
    # The part of a live install's output from its summary box on.
    function Get-Summary([string] $Text) { return $Text.Substring($Text.LastIndexOf("$([char] 0x256D)")) }
  }

  It 'frames the logo with the version and the scope' {
    & git -C $sb.Repo init -q
    & git -C $sb.Repo add -A
    & git -C $sb.Repo -c user.name=test -c user.email=test@example.com commit -q -m init
    $sha = "$(& git -C $sb.Repo rev-parse --short HEAD)".Trim()
    $frame = Get-MainFrame
    $frame | Should -Match ([regex]::Escape("  $([char] 0x2554)"))
    $frame | Should -Match ([regex]::Escape([string] [char] 0x2588))
    $frame | Should -Match ([regex]::Escape("@ $sha"))
    $frame | Should -Match 'global'
  }

  It 'says whether poly is up to date, and stars what has an update, from the saved check' {
    Write-TestJson $cache ([ordered]@{ checked = (Get-Date).ToUniversalTime().ToString('o'); poly = [ordered]@{ behind = 0 }; tools = @(); skills = @() })
    $frame = Get-MainFrame
    $frame | Should -Match 'up to date'
    $frame | Should -Not -Match $star
    Write-TestJson $cache ([ordered]@{ checked = (Get-Date).ToUniversalTime().ToString('o'); poly = [ordered]@{ behind = 3 }; tools = @('git'); skills = @('demo', 'other') })
    $frame = Get-MainFrame
    $frame | Should -Match "Update poly\s+$star new version"
    $frame | Should -Match "Update tools\s+$star 1 update"
    $frame | Should -Match "Update skills\s+$star 2 updates"
    $frame | Should -Match "$star update available"
  }

  It 'check-updates saves which skills have a newer commit' {
    Remove-Item -LiteralPath $cache -Force -ErrorAction SilentlyContinue
    # No tools to ask: the tests never use the network. demo is installed at its first commit.
    Write-TestJson (Join-Path $sb.Repo 'manifest/tools.json') ([ordered]@{ tools = @() })
    (Invoke-Poly $sb @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    $run = Invoke-Poly $sb @('check-updates')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $saved = Read-TestJson $cache
    $saved.Contains('checked') | Should -BeTrue
    @($saved['skills']) | Should -Contain 'demo'
  }

  It 'shows install as a live screen with a bar, each section and the last lines, then a summary box' {
    $live = New-PolySandbox (Join-Path $TestDrive 'look-live')
    $run = Invoke-Poly $live @('install', '-SkipPlugins') -Environment @{ POLYMATE_LIVE = '1'; POLYMATE_COLUMNS = '100'; POLYMATE_LINES = '40' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'Installing'
    $run.Text | Should -Match ([regex]::Escape([string] [char] 0x2501))
    $run.Text | Should -Match '100%'
    $run.Text | Should -Match "$([char] 0x2713) Files"
    $summary = Get-Summary $run.Text
    $summary | Should -Match "$([char] 0x2714) Done"
    $summary | Should -Match 'Files \d+'
    $summary | Should -Match 'Restart Claude Code'
    # The log lives in the Claude folder; a long path wraps onto the next line of the box.
    ($summary -replace "[\s$([char] 0x2502)]", '') | Should -Match ([regex]::Escape('Fulllog:') + '.+' + [regex]::Escape((Join-Path 'home' '.claude') + [IO.Path]::DirectorySeparatorChar + 'poly-install.log'))
  }

  It 'never shows or logs an MCP secret it fills in, keeps short values and colors intact, and keeps the log in the Claude folder (live: <live>)' -TestCases @(
    @{ live = $true }
    @{ live = $false }
  ) {
    $sb2 = New-PolySandbox (Join-Path $TestDrive "look-secret-$live")
    $value = 'tok-9f3k2-very-secret'
    # The repository's server needs a secret this machine already has, and differs in its args,
    # so install adds it again through claude with the secret filled in.
    $mcpFile = Join-Path $sb2.Repo 'manifest/mcp.json'
    $mcp = Read-TestJson $mcpFile
    $mcp['mcpServers']['vault'] = [ordered]@{ command = 'vault'; args = @('serve', '--v2'); env = [ordered]@{ TOKEN = '{{SECRET}}'; DEBUG = '{{SECRET}}' } }
    Write-TestJson $mcpFile $mcp
    Write-TestJson (Join-Path $sb2.Home '.claude.json') ([ordered]@{ mcpServers = [ordered]@{ vault = [ordered]@{ command = 'vault'; args = @('serve'); env = [ordered]@{ TOKEN = $value; DEBUG = '1' } } } })
    $environment = if ($live) { @{ POLYMATE_LIVE = '1'; POLYMATE_COLUMNS = '100'; POLYMATE_LINES = '40'; POLYMATE_COLOR = '1' } } else { @{ POLYMATE_PLAIN = '1'; POLYMATE_COLOR = '1' } }
    $run = Invoke-Poly $sb2 @('install', '-SkipPlugins') -Environment $environment
    $run.ExitCode | Should -Be 0 -Because $run.Text
    # The server did get its secret.
    (Read-TestJson (Join-Path $sb2.Home '.claude.json'))['mcpServers']['vault']['env']['TOKEN'] | Should -Be $value
    $run.Text | Should -Match 'mcp add-json vault'
    $run.Text | Should -Not -Match ([regex]::Escape($value))
    # A short value (a flag, a port) is no credential: it stays as it is, and so do the colors around it.
    # The live screen cuts the long add-json line, so there the full line is read from the log.
    $log = Join-Path $sb2.Home 'poly-install.log'
    $full = if ($live) { [IO.File]::ReadAllText($log) } else { $run.Text }
    $full | Should -Match ([regex]::Escape('"DEBUG":"1"'))
    $full | Should -Match '--scope user'
    $run.Text | Should -Not -Match '\[\d+;2;'
    if ($live) {
      Test-Path -LiteralPath $log | Should -BeTrue
      [IO.File]::ReadAllText($log) | Should -Match 'mcp add-json vault'
      [IO.File]::ReadAllText($log) | Should -Not -Match ([regex]::Escape($value))
      if (-not $IsWindows) { [IO.File]::GetUnixFileMode($log) | Should -Be ([IO.UnixFileMode] 'UserRead, UserWrite') }
      $flat = (Get-Summary $run.Text) -replace "[\s$([char] 0x2502)]", ''
      $flat | Should -Match 'Fulllog:'
      $flat | Should -Match ([regex]::Escape((Join-Path 'home' '.claude') + [IO.Path]::DirectorySeparatorChar + 'poly-install.log'))
    }
  }

  It 'lists every warning in the summary box, and runs the plugin commands under the live screen' {
    $live = New-PolySandbox (Join-Path $TestDrive 'look-warn')
    # Gentle Shell as it ships, with Gentle AI's installer: no warning of its own.
    $installer = Join-Path $TestDrive 'look-warn/installer/gentle-ai.ps1'
    New-GentleAiInstaller $installer
    (Invoke-Poly $live @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer }).ExitCode | Should -Be 0
    Set-Content -LiteralPath (Join-Path $live.Home 'agents/stray.md') -Value 'stray'
    # A file install replaces (so a backup is made), and a plugin to install through claude.
    Set-Content -LiteralPath (Join-Path $live.Home 'skills/own-one/SKILL.md') -Value 'changed here'
    $settingsFile = Join-Path $live.Repo 'manifest/settings.json'
    $settings = Read-TestJson $settingsFile
    $settings['enabledPlugins']['new@m'] = $true
    Write-TestJson $settingsFile $settings
    Set-Content -LiteralPath $live.Log -Value $null
    $run = Invoke-Poly $live @('install') -Environment @{ POLYMATE_LIVE = '1'; POLYMATE_COLUMNS = '100'; POLYMATE_LINES = '40'; POLYMATE_GENTLE_AI = $installer }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $summary = Get-Summary $run.Text
    $summary | Should -Match '1 warning'
    $summary | Should -Match 'only on this machine: agents/stray.md'
    $summary | Should -Match 'Backups:'
    $summary | Should -Match 'poly-\d{8}-\d{6}'
    Get-Content $live.Log | Should -Contain 'plugin install new@m'
  }

  It 'ends a first install, which also adds the poly command, with one summary box (bin on PATH: <onPath>)' -TestCases @(
    @{ onPath = $true }
    @{ onPath = $false }
  ) {
    $first = New-PolySandbox (Join-Path $TestDrive "look-first-$onPath")
    Remove-Item -LiteralPath (Join-Path $first.Shim 'poly.ps1') -Force
    # No poly command anywhere on PATH, as on a machine poly was never installed on.
    $sep = [IO.Path]::PathSeparator
    $path = @($first.Shim) + @(if ($onPath) { $first.Bin }) + @($env:PATH -split [regex]::Escape($sep) | Where-Object { $_ -and -not (Get-ChildItem -LiteralPath $_ -Filter 'poly*' -ErrorAction SilentlyContinue) })
    $run = Invoke-Poly $first @('install', '-SkipPlugins') -Environment @{ POLYMATE_LIVE = '1'; POLYMATE_COLUMNS = '100'; POLYMATE_LINES = '40'; PATH = ($path -join $sep) }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    ([regex]::Matches($run.Text, [regex]::Escape("$([char] 0x2714) Done"))).Count | Should -Be 1 -Because $run.Text
    $summary = Get-Summary $run.Text
    $summary | Should -Match 'Restart Claude Code'
    $summary | Should -Match 'poly command'
    # Every line of the box keeps its right border: a long path wraps instead of being cut.
    foreach ($line in @($summary -split "`n" | Where-Object { $_ -match [char] 0x2502 })) { $line.TrimEnd() | Should -Match "$([char] 0x2502)$" }
    $flat = $summary -replace "[\s$([char] 0x2502)]", ''
    if ($onPath) { $flat | Should -Match 'Openanewterminal' }
    else {
      $flat | Should -Match ([regex]::Escape("$($first.Bin)isnotonyourPATH"))
      # Windows says where to add it; Linux and macOS give the line for the shell profile.
      $advice = if ($IsWindows) { "Add$($first.Bin)toyourPATH,orrun" } else { "exportPATH=`"$($first.Bin):`$PATH`"" }
      $flat | Should -Match ([regex]::Escape($advice))
    }
  }

  It 'shows no star and keeps working when poly.cache.json is not what check-updates writes' -TestCases @(
    @{ text = '5' }
    @{ text = '[1]' }
    @{ text = '{"poly": null}' }
    @{ text = '{"poly": 5, "tools": "abc", "skills": {"a": 1}}' }
    @{ text = '{"poly": {"behind": "many"}, "tools": [1, 2]}' }
  ) {
    Set-Content -LiteralPath $cache -Value $text
    $run = Invoke-Poly $sb -Environment @{ POLYMATE_KEYS = 'Escape'; POLYMATE_LINES = '31'; POLYMATE_COLUMNS = '100' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Not -Match $star
  }

  It 'forgets the saved check once something is updated, so its star goes' {
    Write-TestJson $cache ([ordered]@{ checked = (Get-Date).ToUniversalTime().ToString('o'); scope = ''; poly = [ordered]@{ behind = 0 }; tools = @(); skills = @('demo') })
    $run = Invoke-Poly $sb @('skills', 'demo')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $cache | Should -Not -Exist
  }

  It 'forgets the saved check after an update chosen in the menu, so the menu drops its star' {
    Write-TestJson $cache ([ordered]@{ checked = (Get-Date).ToUniversalTime().ToString('o'); scope = ''; poly = [ordered]@{ behind = 0 }; tools = @(); skills = @('demo') })
    # Main menu: Update skills; mark demo; update; back to the menu; quit.
    $keys = Join-Keys @('Down', 4, 'Enter', 'Space', 'Enter', 'Enter', 'Escape')
    $run = Invoke-Poly $sb -Environment @{ POLYMATE_KEYS = $keys; POLYMATE_LINES = '31'; POLYMATE_COLUMNS = '100' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'Restart Claude Code so it loads the new skills'
    $cache | Should -Not -Exist
    $frames = Get-MenuFrames $run.Text
    ($frames[0] -join "`n") | Should -Match "Update skills\s+$star 1 update"
    ($frames[-1] -join "`n") | Should -Not -Match $star
  }

  It 'keeps the saved check when an upgrade cannot pull' {
    Write-TestJson $cache ([ordered]@{ checked = (Get-Date).ToUniversalTime().ToString('o'); scope = ''; poly = [ordered]@{ behind = 2 }; tools = @(); skills = @() })
    # The sandbox's repository follows no remote branch, so the pull cannot run.
    $run = Invoke-Poly $sb @('upgrade')
    $run.ExitCode | Should -Be 1 -Because $run.Text
    $cache | Should -Exist
  }

  It 'forgets the saved check once the pull went through, even when the install after it fails' {
    $up = New-PolySandbox (Join-Path $TestDrive 'look-pulled')
    $remote = Join-Path $TestDrive 'look-pulled/remote.git'
    Invoke-TestGit $up.Repo @('init', '-q') | Out-Null
    Invoke-TestGit $up.Repo @('add', '-A') | Out-Null
    Invoke-TestGit $up.Repo @('commit', '-q', '-m', 'sandbox') | Out-Null
    Invoke-TestGit $TestDrive @('clone', '-q', '--bare', $up.Repo, $remote) | Out-Null
    Invoke-TestGit $up.Repo @('remote', 'add', 'origin', $remote) | Out-Null
    Invoke-TestGit $up.Repo @('fetch', '-q', 'origin') | Out-Null
    $branch = "$(Invoke-TestGit $up.Repo @('rev-parse', '--abbrev-ref', 'HEAD'))".Trim()
    Invoke-TestGit $up.Repo @('branch', '-q', '-u', "origin/$branch") | Out-Null
    $upCache = Join-Path $up.Repo 'poly.cache.json'
    Write-TestJson $upCache ([ordered]@{ checked = (Get-Date).ToUniversalTime().ToString('o'); scope = ''; poly = [ordered]@{ behind = 1 }; tools = @(); skills = @() })
    # The pull has nothing to bring and succeeds; the install after it cannot read its MCP manifest.
    Set-Content -LiteralPath (Join-Path $up.Repo 'manifest/mcp.json') -Value '{'
    $run = Invoke-Poly $up @('upgrade')
    $run.ExitCode | Should -Not -Be 0 -Because $run.Text
    $upCache | Should -Not -Exist
  }

  It 'forgets the saved check when a tool update stops with an error' {
    $toolsFile = Join-Path $sb.Repo 'manifest/tools.json'
    $saved = [IO.File]::ReadAllText($toolsFile)
    # git is on every test machine; its updater here is a program that does not exist.
    $git = [ordered]@{ name = 'git'; neededBy = 'tests'; install = 'git'; version = @('git', '--version'); update = [ordered]@{ windows = @('poly-no-such-updater'); other = @('poly-no-such-updater') } }
    Write-TestJson $toolsFile ([ordered]@{ tools = @($git) })
    try {
      Write-TestJson $cache ([ordered]@{ checked = (Get-Date).ToUniversalTime().ToString('o'); scope = ''; poly = [ordered]@{ behind = 0 }; tools = @('git'); skills = @() })
      $run = Invoke-Poly $sb @('tools', 'git')
      $run.ExitCode | Should -Not -Be 0 -Because $run.Text
      $cache | Should -Not -Exist
    }
    finally { [IO.File]::WriteAllText($toolsFile, $saved) }
  }

  It 'keeps the plain listing when the output is not a terminal' {
    $run = Invoke-Poly $sb @('install', '-SkipPlugins')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match "$([char] 0x25C6) Files"
    $run.Text | Should -Not -Match '100%'
    $run.Text | Should -Not -Match ([regex]::Escape([string] [char] 0x256D))
  }
}

Describe 'the console output speaks the menu language' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'spanish')
    $es = @{ POLYMATE_LANG = 'es' }
    # The section names install, doctor and list print in English.
    $english = @('Models', 'Files', 'Settings', 'MCP servers', 'Skills from their repositories', 'Not managed by poly', 'Tools', 'Subagent models')
    function Get-Sections([string] $Text) { return @([regex]::Matches($Text, "(?m)^\s*$([char] 0x25C6) (.+?)\s*$") | ForEach-Object { $_.Groups[1].Value }) }
  }

  It 'has a Spanish translation for every fixed text the script translates' {
    $source = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '../poly.ps1')
    $strings = (Read-TestJson (Join-Path $PSScriptRoot '../locales/es.json'))['strings']
    $keys = @([regex]::Matches($source, "\bT '((?:[^']|'')*)'") | ForEach-Object { $_.Groups[1].Value.Replace("''", "'") }) +
      @([regex]::Matches($source, "\b(?:Section|Say|Ok|Warn|Step|Done|Note|Drift-Note) '((?:[^']|'')+)'") | ForEach-Object { $_.Groups[1].Value.Replace("''", "'") })
    $missing = @($keys | Sort-Object -Unique | Where-Object { -not $strings.Contains($_) })
    $missing | Should -BeNullOrEmpty
  }

  It 'prints install, its summary box, doctor and list in Spanish' {
    $plain = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $es
    $plain.ExitCode | Should -Be 0 -Because $plain.Text
    $live = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment ($es + @{ POLYMATE_LIVE = '1'; POLYMATE_COLUMNS = '100'; POLYMATE_LINES = '40' })
    $doctor = Invoke-Poly $sb @('doctor', '-Offline') -Environment $es
    $list = Invoke-Poly $sb @('list', '-Offline') -Environment $es
    foreach ($run in $plain, $doctor, $list) {
      foreach ($name in (Get-Sections $run.Text)) { $name | Should -Not -BeIn $english -Because $run.Text }
    }
    $plain.Text | Should -Match "$([char] 0x25C6) Modelos"
    $plain.Text | Should -Not -Match 'Backups go to|Restart Claude Code|Done\.'
    $summary = $live.Text.Substring($live.Text.LastIndexOf([string] [char] 0x256D))
    $summary | Should -Not -Match 'Done|Restart|Models|Files'
    $doctor.Text | Should -Not -Match 'In sync|files checked'
    $list.Text | Should -Not -Match 'Update one with|Skills kept in this repository'
  }
}

Describe 'the machine interface: api state, api save and JSON events' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'api')
    # Each line a program reads: one JSON object per event.
    function Get-Events([string] $Text) {
      return @($Text -split "`n" | Where-Object { $_.Trim() } | ForEach-Object { $_ | ConvertFrom-Json -AsHashtable })
    }
  }

  It 'describes the choices, what can be chosen, the scope and the version as JSON' {
    $run = Invoke-Poly $sb @('api', 'state')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $state = $run.Text | ConvertFrom-Json -AsHashtable
    $state['choices']['persona'] | Should -Be 'gentleman'
    @($state['choices']['skills']) | Should -Contain 'demo'
    @($state['options']['personas'] | ForEach-Object { $_['value'] }) | Should -Contain 'neutral'
    @($state['options']['skills'] | ForEach-Object { $_['name'] }) | Should -Contain 'demo'
    # Nothing installed yet, and no Gentle Shell on this machine.
    $demo = @($state['options']['skills'] | Where-Object { $_['name'] -eq 'demo' })[0]
    $demo['installed']['claude'] | Should -Be 'missing'
    $demo['installed']['gentle'] | Should -BeNullOrEmpty
    @($state['options']['modelPresets'] | ForEach-Object { $_['value'] }) | Should -Contain 'balanced'
    $state['scope']['project'] | Should -BeNullOrEmpty
    $state.Contains('version') | Should -BeTrue
    $state.Contains('updates') | Should -BeTrue
  }

  It 'answers when the repository has no claude/skills folder, as a fresh clone has' {
    $bare = New-PolySandbox (Join-Path $TestDrive 'api-no-skills')
    Remove-Item -LiteralPath (Join-Path $bare.Repo 'claude/skills') -Recurse -Force
    $run = Invoke-Poly $bare @('api', 'state')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $state = $run.Text | ConvertFrom-Json -AsHashtable
    @($state['options']['skills'] | ForEach-Object { $_['name'] }) | Should -Contain 'demo'
    @($state['options']['skills'] | Where-Object { $_['kind'] -eq 'repository' } | ForEach-Object { $_['name'] }) | Should -Not -Contain 'own-one'
  }

  It 'saves choices given as JSON, and api state reads them back' {
    $choices = (Invoke-Poly $sb @('api', 'state')).Text | ConvertFrom-Json -AsHashtable
    $wanted = $choices['choices']
    $wanted['persona'] = 'neutral'
    $wanted['skills'] = @($wanted['skills'] | Where-Object { $_ -ne 'demo' })
    $file = Join-Path $TestDrive 'api-choices.json'
    Write-TestJson $file $wanted
    $run = Invoke-Poly $sb @('api', 'save', $file)
    $run.ExitCode | Should -Be 0 -Because $run.Text
    ($run.Text | ConvertFrom-Json -AsHashtable)['saved'] | Should -BeTrue
    $local = Read-TestJson (Join-Path $sb.Repo 'poly.local.json')
    $local['persona'] | Should -Be 'neutral'
    $local['skills']['demo'] | Should -BeFalse
    $again = (Invoke-Poly $sb @('api', 'state')).Text | ConvertFrom-Json -AsHashtable
    $again['choices']['persona'] | Should -Be 'neutral'
  }

  It 'refuses choices it does not know, and says why as JSON' {
    $file = Join-Path $TestDrive 'api-bad.json'
    Set-Content -LiteralPath $file -Value '{"persona": "pirate"}'
    $before = [IO.File]::ReadAllText((Join-Path $sb.Repo 'poly.local.json'))
    $run = Invoke-Poly $sb @('api', 'save', $file)
    $run.ExitCode | Should -Be 1 -Because $run.Text
    ($run.Text | ConvertFrom-Json -AsHashtable)['error'] | Should -Match 'pirate'
    [IO.File]::ReadAllText((Join-Path $sb.Repo 'poly.local.json')) | Should -Be $before
  }

  It 'reports install as one JSON event per line, from its first section to done' {
    $run = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment @{ POLYMATE_EVENTS = 'json'; POLYMATE_LIVE = '1' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $events = Get-Events $run.Text
    $events[0]['type'] | Should -BeIn @('section', 'say')
    $events[-1]['type'] | Should -Be 'done'
    @($events | Where-Object { $_['type'] -eq 'section' } | ForEach-Object { $_['text'] }) | Should -Contain 'MCP servers'
    @($events | Where-Object { $_['type'] -eq 'step' }).Count | Should -BeGreaterThan 0
    # The claude commands run under the events too: their own lines arrive as output events.
    @($events | Where-Object { $_['type'] -eq 'step' -and $_['text'] -match '^claude mcp' }).Count | Should -BeGreaterThan 0
  }

  It 'reports doctor as JSON events, differences included' {
    Remove-Item -LiteralPath (Join-Path $sb.Home 'CLAUDE.md') -Force
    $run = Invoke-Poly $sb @('doctor', '-Offline') -Environment @{ POLYMATE_EVENTS = 'json' }
    $events = Get-Events $run.Text
    @($events | Where-Object { $_['type'] -eq 'drift' -and $_['text'] -match 'CLAUDE\.md' }).Count | Should -Be 1
    @($events | Where-Object { $_['type'] -eq 'ok' }).Count | Should -BeGreaterThan 0
  }
}

Describe 'setup with no plugins listed' {
  It 'passes over the plugins step, going forward and back' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'noplugins')
    # Forward to the skills step, back once (to permissions, past the empty plugins step), then out.
    $keys = Join-Keys @('Enter', 6, 'Escape', 'Escape', 8)
    $run = Invoke-Poly $sb -Environment @{ POLYMATE_KEYS = $keys; POLYMATE_LINES = '40'; POLYMATE_COLUMNS = '100' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $titles = @(foreach ($frame in (Get-MenuFrames $run.Text)) { $frame | Where-Object { $_ -match 'Step \d of 9' } | Select-Object -First 1 })
    ($titles -join "`n") | Should -Not -Match 'Step 6 of 9'
    ($titles -join "`n") | Should -Match 'Step 7 of 9'
    $titles[6] | Should -Match 'Step 5 of 9'
  }
}

Describe 'backups of a replaced skill' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'skill-backups')
    Invoke-Poly $sb @('install', '-SkipPlugins') | Out-Null
  }

  It 'numbers the copy when the backups already hold that skill' {
    # Another run in the same second, or an earlier replacement in this run, already moved demo
    # to the backups. The stamp is not known in advance, so every second ahead is taken.
    $demo = Join-Path $sb.Home 'skills/demo'
    $relative = [IO.Path]::GetRelativePath([Environment]::GetFolderPath('UserProfile'), $demo)
    if ([IO.Path]::IsPathRooted($relative) -or $relative.StartsWith('..')) {
      $relative = 'outside-home/' + ([IO.Path]::GetFullPath($demo).Replace(':', '').TrimStart('\', '/'))
    }
    $start = Get-Date
    foreach ($second in 0..60) {
      $taken = Join-Path $sb.Home "backups/poly-$($start.AddSeconds($second).ToString('yyyyMMdd-HHmmss'))/$relative"
      New-Item -ItemType Directory -Force -Path $taken | Out-Null
      Set-Content -LiteralPath (Join-Path $taken 'SKILL.md') -Value 'earlier backup'
    }
    $run = Invoke-Poly $sb @('skills', 'demo')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    Get-Content -Raw (Join-Path $demo 'SKILL.md') | Should -Not -Match 'Version A'
    $copies = @(Get-ChildItem -Recurse -Force -Directory (Join-Path $sb.Home 'backups') -Filter 'demo-2')
    $copies.Count | Should -Be 1
    Get-Content -Raw (Join-Path $copies[0].FullName 'SKILL.md') | Should -Match 'Version A'
    # The earlier backup is left as it was: nothing moved into it.
    Join-Path $copies[0].Parent.FullName 'demo/demo' | Should -Not -Exist
    Get-Content -Raw (Join-Path $copies[0].Parent.FullName 'demo/SKILL.md') | Should -Match 'earlier backup'
  }
}

Describe 'extras: what poly does not manage' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'extras')
    Invoke-Poly $sb @('install', '-SkipPlugins') | Out-Null
    Write-TestJson (Join-Path $sb.Home 'plugins/installed_plugins.json') ([ordered]@{
        version = 2
        plugins = [ordered]@{ 'extra@market' = @([ordered]@{ scope = 'user'; installPath = 'x' }) }
      })
    $claudeJson = Join-Path $sb.Home '.claude.json'
    $json = Read-TestJson $claudeJson
    $json['mcpServers']['higgsfield'] = [ordered]@{ type = 'http'; url = 'https://example.com/mcp' }
    Write-TestJson $claudeJson $json
  }

  It 'shows a plugin and an MCP server in doctor without counting them as differences' {
    $doctor = Invoke-Poly $sb @('doctor', '-Offline')
    $doctor.ExitCode | Should -Be 0 -Because $doctor.Text
    $doctor.Text | Should -Match 'Not managed by poly'
    $doctor.Text | Should -Match 'poly extras mcp:higgsfield'
  }

  It 'lists the plugins, MCP servers and skills outside the catalog, and nothing else' {
    # The app's synced skills, an excluded skill (poly.json) and a folder without SKILL.md are left out.
    # Unity-MCP-Skill: poly.json excludes skills/unity-mcp-skill, whatever the case.
    foreach ($dir in 'skills/mine', 'skills/synced/account/kept', 'skills/Unity-MCP-Skill') {
      New-Item -ItemType Directory -Force -Path (Join-Path $sb.Home $dir) | Out-Null
      Set-Content -LiteralPath (Join-Path $sb.Home "$dir/SKILL.md") -Value "---`nname: x`n---"
    }
    New-Item -ItemType Directory -Force -Path (Join-Path $sb.Home 'skills/not-a-skill') | Out-Null
    $run = Invoke-Poly $sb @('extras')
    $run.ExitCode | Should -Be 0
    $run.Text | Should -Match 'plugin\s+extra@market'
    $run.Text | Should -Match 'mcp\s+higgsfield'
    $run.Text | Should -Match 'skill\s+mine'
    foreach ($kept in 'synced', 'unity-mcp-skill', 'not-a-skill', 'demo', 'own-one', 'codegraph') { $run.Text | Should -Not -Match "\s$kept\b" }
  }

  It 'removes nothing with -DryRun' {
    (Invoke-Poly $sb @('extras', 'skill:mine', 'higgsfield', '-DryRun')).ExitCode | Should -Be 0
    Join-Path $sb.Home 'skills/mine/SKILL.md' | Should -Exist
    (Read-TestJson $claudeJson)['mcpServers'].Keys | Should -Contain 'higgsfield'
  }

  It 'removes the ones named, with backups, and leaves the rest' {
    $run = Invoke-Poly $sb @('extras', 'mine', 'higgsfield', 'extra@market')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    Join-Path $sb.Home 'skills/mine' | Should -Not -Exist
    @(Get-ChildItem -Recurse -Force -Filter 'SKILL.md' (Join-Path $sb.Home 'backups') | Where-Object { $_.Directory.Name -eq 'mine' }) | Should -Not -BeNullOrEmpty
    (Read-TestJson $claudeJson)['mcpServers'].Keys | Should -Not -Contain 'higgsfield'
    (Read-TestJson $claudeJson)['mcpServers'].Keys | Should -Contain 'engram'
    Get-Content $sb.Log | Should -Contain 'plugin uninstall extra@market --scope user --keep-data'
    Join-Path $sb.Home 'skills/synced/account/kept/SKILL.md' | Should -Exist
    (Invoke-Poly $sb @('extras')).Text | Should -Match 'nothing: everything here comes from poly'
  }

  It 'refuses a name it does not find' {
    $run = Invoke-Poly $sb @('extras', 'nope')
    $run.ExitCode | Should -Be 1
    $run.Text | Should -Match 'nope is not something poly leaves unmanaged here'
  }

  It 'refuses what poly manages' {
    (Invoke-Poly $sb @('extras', 'demo')).ExitCode | Should -Be 1
    (Invoke-Poly $sb @('extras', 'mcp:engram')).ExitCode | Should -Be 1
    (Read-TestJson $claudeJson)['mcpServers'].Keys | Should -Contain 'engram'
  }

  It 'removes a name given twice once' {
    $json = Read-TestJson $claudeJson
    $json['mcpServers']['twice'] = [ordered]@{ type = 'http'; url = 'https://example.com/twice' }
    Write-TestJson $claudeJson $json
    (Invoke-Poly $sb @('extras', 'twice', 'mcp:TWICE')).ExitCode | Should -Be 0
    @(Get-Content $sb.Log | Where-Object { $_ -eq 'mcp remove twice --scope user' }).Count | Should -Be 1
  }

  It 'quotes a name with a space in the hint, and takes it back as written' {
    $json = Read-TestJson $claudeJson
    $json['mcpServers']['my server'] = [ordered]@{ type = 'http'; url = 'https://example.com/spaced' }
    Write-TestJson $claudeJson $json
    (Invoke-Poly $sb @('doctor', '-Offline')).Text | Should -Match ([regex]::Escape('poly extras "mcp:my server"'))
    (Invoke-Poly $sb @('extras', 'mcp:my server')).ExitCode | Should -Be 0
    (Read-TestJson $claudeJson)['mcpServers'].Keys | Should -Not -Contain 'my server'
  }

  It 'puts a name a shell would expand in single quotes' {
    $json = Read-TestJson $claudeJson
    # $ expands in PowerShell and POSIX shells, ! in interactive bash and zsh, a curly double
    # quote closes a double-quoted string in PowerShell.
    $curly = "say$([char] 0x201C)hi$([char] 0x201D)"
    foreach ($name in 'a$b', 'a!b', $curly) { $json['mcpServers'][$name] = [ordered]@{ type = 'http'; url = 'https://example.com/odd' } }
    Write-TestJson $claudeJson $json
    $doctor = (Invoke-Poly $sb @('doctor', '-Offline')).Text
    foreach ($name in 'a$b', 'a!b', $curly) { $doctor | Should -Match ([regex]::Escape("poly extras 'mcp:$name'")) }
    (Invoke-Poly $sb @('extras', 'mcp:a$b', 'mcp:a!b', "mcp:$curly")).ExitCode | Should -Be 0
  }

  It 'writes a single quote in a name as the shell reads it' {
    $json = Read-TestJson $claudeJson
    $json['mcpServers']["it's`$x"] = [ordered]@{ type = 'http'; url = 'https://example.com/quote' }
    Write-TestJson $claudeJson $json
    $expected = if ($IsWindows) { "'mcp:it''s`$x'" } else { "'mcp:it'\''s`$x'" }
    (Invoke-Poly $sb @('doctor', '-Offline')).Text | Should -Match ([regex]::Escape("poly extras $expected"))
    (Invoke-Poly $sb @('extras', "mcp:it's`$x")).ExitCode | Should -Be 0
  }

  It 'removes an extra named like a managed one only by its exact name' {
    $json = Read-TestJson $claudeJson
    $json['mcpServers']['Engram'] = [ordered]@{ type = 'http'; url = 'https://example.com/Engram' }
    Write-TestJson $claudeJson $json
    # engram is the managed server's name; ENGRAM matches both: neither is the extra's own.
    foreach ($typed in 'engram', 'ENGRAM') {
      $run = Invoke-Poly $sb @('extras', $typed)
      $run.ExitCode | Should -Be 1
      $run.Text | Should -Match 'mcp engram \(managed by poly\)'
      $run.Text | Should -Match 'type mcp:Engram'
    }
    $servers = @((Read-TestJson $claudeJson)['mcpServers'].Keys)
    $servers -ccontains 'Engram' | Should -BeTrue
    $servers -ccontains 'engram' | Should -BeTrue
    (Invoke-Poly $sb @('extras', 'Engram')).ExitCode | Should -Be 0
    @((Read-TestJson $claudeJson)['mcpServers'].Keys) -ccontains 'Engram' | Should -BeFalse
  }

  It 'asks for the kind when poly manages the name under another kind' {
    New-Item -ItemType Directory -Force -Path (Join-Path $sb.Home 'skills/engram') | Out-Null
    Set-Content -LiteralPath (Join-Path $sb.Home 'skills/engram/SKILL.md') -Value "---`nname: engram`n---"
    $run = Invoke-Poly $sb @('extras', 'engram')
    $run.ExitCode | Should -Be 1
    $run.Text | Should -Match 'add the kind, such as skill:engram'
    Join-Path $sb.Home 'skills/engram/SKILL.md' | Should -Exist
    (Invoke-Poly $sb @('extras', 'skill:engram')).ExitCode | Should -Be 0
    Join-Path $sb.Home 'skills/engram' | Should -Not -Exist
    (Read-TestJson $claudeJson)['mcpServers'].Keys | Should -Contain 'engram'
  }

  It 'asks for the kind even when only one of the two kinds matches the case typed' {
    $json = Read-TestJson $claudeJson
    $json['mcpServers']['Delta'] = [ordered]@{ type = 'http'; url = 'https://example.com/Delta' }
    Write-TestJson $claudeJson $json
    New-Item -ItemType Directory -Force -Path (Join-Path $sb.Home 'skills/delta') | Out-Null
    Set-Content -LiteralPath (Join-Path $sb.Home 'skills/delta/SKILL.md') -Value "---`nname: delta`n---"
    $run = Invoke-Poly $sb @('extras', 'delta')
    $run.ExitCode | Should -Be 1
    $run.Text | Should -Match 'add the kind'
    Join-Path $sb.Home 'skills/delta/SKILL.md' | Should -Exist
    (Invoke-Poly $sb @('extras', 'mcp:Delta', 'skill:delta')).ExitCode | Should -Be 0
  }

  It 'quotes the name in the hint that asks for the kind' {
    $json = Read-TestJson $claudeJson
    $json['mcpServers']['my thing'] = [ordered]@{ type = 'http'; url = 'https://example.com/thing' }
    Write-TestJson $claudeJson $json
    New-Item -ItemType Directory -Force -Path (Join-Path $sb.Home 'skills/my thing') | Out-Null
    Set-Content -LiteralPath (Join-Path $sb.Home 'skills/my thing/SKILL.md') -Value "---`nname: my-thing`n---"
    $run = Invoke-Poly $sb @('extras', 'my thing')
    $run.ExitCode | Should -Be 1
    $run.Text | Should -Match ([regex]::Escape('add the kind, such as "mcp:my thing"'))
    (Invoke-Poly $sb @('extras', 'mcp:my thing', 'skill:my thing')).ExitCode | Should -Be 0
  }

  It 'tells apart names that differ only in case' {
    # Keys in .claude.json keep their case, so both servers exist on every system.
    $json = Read-TestJson $claudeJson
    foreach ($name in 'Gamma', 'gamma') { $json['mcpServers'][$name] = [ordered]@{ type = 'http'; url = "https://example.com/$name" } }
    Write-TestJson $claudeJson $json
    $neither = Invoke-Poly $sb @('extras', 'GAMMA')
    $neither.ExitCode | Should -Be 1
    $neither.Text | Should -Match 'type one exactly: mcp:Gamma, mcp:gamma'
    $run = Invoke-Poly $sb @('extras', 'gamma')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $servers = @((Read-TestJson $claudeJson)['mcpServers'].Keys)
    $servers -ccontains 'Gamma' | Should -BeTrue
    $servers -ccontains 'gamma' | Should -BeFalse
    (Invoke-Poly $sb @('extras', 'Gamma')).ExitCode | Should -Be 0
    @((Read-TestJson $claudeJson)['mcpServers'].Keys) | Should -Not -Contain 'Gamma'
  }

  It 'asks for the kind when a name belongs to things of two kinds' {
    $json = Read-TestJson $claudeJson
    $json['mcpServers']['both'] = [ordered]@{ type = 'http'; url = 'https://example.com/both' }
    Write-TestJson $claudeJson $json
    New-Item -ItemType Directory -Force -Path (Join-Path $sb.Home 'skills/both') | Out-Null
    Set-Content -LiteralPath (Join-Path $sb.Home 'skills/both/SKILL.md') -Value "---`nname: both`n---"
    $run = Invoke-Poly $sb @('extras', 'both')
    $run.ExitCode | Should -Be 1
    $run.Text | Should -Match 'add the kind, such as mcp:both'
    (Invoke-Poly $sb @('extras', 'mcp:both', 'skill:both')).ExitCode | Should -Be 0
  }

  It 'lists a skill whose name differs from a managed one only in case, on a case-sensitive system' -Skip:(-not $IsLinux) {
    New-Item -ItemType Directory -Force -Path (Join-Path $sb.Home 'skills/Demo') | Out-Null
    Set-Content -LiteralPath (Join-Path $sb.Home 'skills/Demo/SKILL.md') -Value "---`nname: Demo`n---"
    (Invoke-Poly $sb @('extras')).Text | Should -Match 'skill\s+Demo'
    # demo, typed exactly, is the managed skill: Demo stays.
    (Invoke-Poly $sb @('extras', 'demo')).ExitCode | Should -Be 1
    Join-Path $sb.Home 'skills/Demo/SKILL.md' | Should -Exist
    (Invoke-Poly $sb @('extras', 'Demo')).ExitCode | Should -Be 0
    Join-Path $sb.Home 'skills/Demo' | Should -Not -Exist
    Join-Path $sb.Home 'skills/demo/SKILL.md' | Should -Exist
  }

  It 'keeps every removed server in the backup when it removes several at once' {
    $json = Read-TestJson $claudeJson
    foreach ($name in 'alpha', 'beta') { $json['mcpServers'][$name] = [ordered]@{ type = 'http'; url = "https://example.com/$name" } }
    Write-TestJson $claudeJson $json
    $run = Invoke-Poly $sb @('extras', 'alpha', 'beta')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    (Read-TestJson $claudeJson)['mcpServers'].Keys | Should -Not -Contain 'alpha'
    # The first copy holds the file as it was before the first removal; the copy taken before
    # the second removal goes beside it with a number, so neither overwrites the other.
    # The number goes before the extension (.claude-2.json), so a copy still opens as JSON.
    $copies = @(Get-ChildItem -Recurse -Force -File (Join-Path $sb.Home 'backups') | Where-Object { $_.Name -match '^\.claude(-\d+)?\.json$' })
    $both = @($copies | Where-Object { $servers = (Read-TestJson $_.FullName)['mcpServers']; $servers.Contains('alpha') -and $servers.Contains('beta') })
    $both.Count | Should -BeGreaterThan 0
    $after = @($copies | Where-Object { $servers = (Read-TestJson $_.FullName)['mcpServers']; $servers.Contains('beta') -and -not $servers.Contains('alpha') })
    $after.Count | Should -BeGreaterThan 0
    $after[-1].Name | Should -Match '^\.claude-\d+\.json$'
  }

  It 'writes no second copy of a file that did not change' {
    Write-TestJson (Join-Path $sb.Home 'plugins/installed_plugins.json') ([ordered]@{
        version = 2
        plugins = [ordered]@{ 'one@market' = @([ordered]@{ scope = 'user' }); 'two@market' = @([ordered]@{ scope = 'user' }) }
      })
    $run = Invoke-Poly $sb @('extras', 'one@market', 'two@market')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $files = @(Get-ChildItem -Recurse -Force -File (Join-Path $sb.Home 'backups') | ForEach-Object Name)
    # The uninstall changes installed_plugins.json between the two removals, and not settings.json.
    $files | Should -Contain 'installed_plugins-2.json'
    @($files | Where-Object { $_ -match '^settings-\d+\.json$' }).Count | Should -Be 0
  }

  It 'removes only what is marked in the menu' {
    foreach ($name in 'first', 'second') {
      New-Item -ItemType Directory -Force -Path (Join-Path $sb.Home "skills/$name") | Out-Null
      Set-Content -LiteralPath (Join-Path $sb.Home "skills/$name/SKILL.md") -Value "---`nname: $name`n---"
    }
    # Main menu: down to "Remove extras"; mark the first; continue; back to the menu; quit.
    $keys = Join-Keys @('Down', 5, 'Enter', 'Space', 'Enter', 'Enter', 'Escape')
    $run = Invoke-Poly $sb -Environment @{ POLYMATE_KEYS = $keys; POLYMATE_LINES = '40'; POLYMATE_COLUMNS = '100' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'Remove extras'
    Join-Path $sb.Home 'skills/first' | Should -Not -Exist
    Join-Path $sb.Home 'skills/second/SKILL.md' | Should -Exist
  }
}

Describe 'extras in a project' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'extras-project')
    $project = Join-Path $TestDrive 'extras-project/app'
    New-Item -ItemType Directory -Force -Path (Join-Path $project '.claude/skills/loose') | Out-Null
    Invoke-TestGit $project @('init', '-q') | Out-Null
    Set-Content -LiteralPath (Join-Path $project '.claude/skills/loose/SKILL.md') -Value "---`nname: loose`n---"
    Write-TestJson (Join-Path $project '.claude/settings.local.json') ([ordered]@{ enabledPlugins = [ordered]@{ 'loc@m' = $true } })
    Write-TestJson (Join-Path $project '.mcp.json') ([ordered]@{ mcpServers = [ordered]@{ 'proj-extra' = [ordered]@{ type = 'http'; url = 'https://example.com' } } })
    Write-TestJson (Join-Path $sb.Home 'plugins/installed_plugins.json') ([ordered]@{
        version = 2
        plugins = [ordered]@{
          'loc@m' = @([ordered]@{ scope = 'local'; projectPath = $project })
          'elsewhere@m' = @([ordered]@{ scope = 'local'; projectPath = (Join-Path $TestDrive 'other') })
          'mine@m' = @([ordered]@{ scope = 'user' })
        }
      })
    # A skill of the global setup with the same name, which must stay.
    New-Item -ItemType Directory -Force -Path (Join-Path $sb.Home 'skills/loose') | Out-Null
    Set-Content -LiteralPath (Join-Path $sb.Home 'skills/loose/SKILL.md') -Value 'global'
  }

  It 'lists only what belongs to the project' {
    $run = Invoke-Poly $sb @('extras', '-Project', $project)
    $run.ExitCode | Should -Be 0
    $run.Text | Should -Match 'plugin\s+loc@m'
    $run.Text | Should -Match 'mcp\s+proj-extra'
    $run.Text | Should -Match 'skill\s+loose'
    $run.Text | Should -Not -Match 'elsewhere@m'
    $run.Text | Should -Not -Match 'mine@m'
  }

  It 'removes them in the project scope and backs up every file it changes' {
    $run = Invoke-Poly $sb @('extras', 'loc@m', 'proj-extra', 'loose', '-Project', $project)
    $run.ExitCode | Should -Be 0 -Because $run.Text
    Get-Content $sb.Log | Should -Contain 'plugin uninstall loc@m --scope local --keep-data'
    (Read-TestJson (Join-Path $project '.mcp.json'))['mcpServers'].Keys | Should -Not -Contain 'proj-extra'
    Join-Path $project '.claude/skills/loose' | Should -Not -Exist
    Join-Path $sb.Home 'skills/loose/SKILL.md' | Should -Exist
    $backups = @(Get-ChildItem -Recurse -Force -File (Join-Path $sb.Home 'backups') | ForEach-Object { $_.FullName.Replace('\', '/') })
    foreach ($file in 'app/.claude/settings.local.json', 'plugins/installed_plugins.json', 'app/.mcp.json', 'app/.claude/skills/loose/SKILL.md') {
      @($backups | Where-Object { $_.EndsWith($file) }).Count | Should -BeGreaterThan 0 -Because "$file must be backed up"
    }
  }

  It 'removes only the server typed exactly when two differ only in case' {
    $mcp = Join-Path $project '.mcp.json'
    # As text: a PowerShell hashtable literal cannot hold two keys that differ only in case.
    Set-Content -LiteralPath $mcp -Value '{"mcpServers":{"Gamma":{"type":"http","url":"https://example.com/G"},"gamma":{"type":"http","url":"https://example.com/g"}}}'
    $run = Invoke-Poly $sb @('extras', 'gamma', '-Project', $project)
    $run.ExitCode | Should -Be 0 -Because $run.Text
    @((Read-TestJson $mcp)['mcpServers'].Keys) | Should -Be @('Gamma')
  }
}

Describe 'what the repository dropped' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'dropped')
    $settingsFile = Join-Path $sb.Repo 'manifest/settings.json'
    $mcpFile = Join-Path $sb.Repo 'manifest/mcp.json'
    $claudeJson = Join-Path $sb.Home '.claude.json'
    $installedFile = Join-Path $sb.Home 'plugins/installed_plugins.json'
    $settings = Read-TestJson $settingsFile
    $settings['enabledPlugins'] = [ordered]@{ 'keep@m' = $true; 'gone@m' = $true }
    $settings['extraKnownMarketplaces'] = [ordered]@{ m = [ordered]@{ source = [ordered]@{ source = 'github'; repo = 'someone/m' } } }
    Write-TestJson $settingsFile $settings
    # A plugin the user installed alone: poly never recorded it.
    Write-TestJson $installedFile ([ordered]@{ version = 2; plugins = [ordered]@{ 'mine@x' = @([ordered]@{ scope = 'user'; installPath = 'x' }) } })
    $first = Invoke-Poly $sb @('install')
  }

  It 'records the plugins and MCP servers it installs' {
    $first.ExitCode | Should -Be 0 -Because $first.Text
    $installed = (Read-TestJson (Join-Path $sb.Repo 'poly.local.json'))['installed']
    @($installed['plugins']) | Should -Be @('gone@m', 'keep@m')
    @($installed['mcp']) | Should -Contain 'codegraph'
    @($installed['mcp']) | Should -Contain 'engram'
  }

  It 'never records a plugin it did not install, once it keeps a record' {
    # mine@x was installed by hand; the repository now lists it, so install has nothing to do.
    $settings = Read-TestJson $settingsFile
    $settings['enabledPlugins']['mine@x'] = $true
    Write-TestJson $settingsFile $settings
    (Invoke-Poly $sb @('install')).ExitCode | Should -Be 0
    Get-Content $sb.Log | Should -Not -Contain 'plugin install mine@x'
    (Read-TestJson (Join-Path $sb.Repo 'poly.local.json'))['installed']['plugins'] | Should -Not -Contain 'mine@x'
    # Dropped again, it is not poly's to point out.
    $settings['enabledPlugins'].Remove('mine@x')
    Write-TestJson $settingsFile $settings
    (Invoke-Poly $sb @('install')).Text | Should -Not -Match 'plugin mine@x'
  }

  It 'survives a hand-broken record' {
    $local = Join-Path $sb.Repo 'poly.local.json'
    $saved = Get-Content -Raw -LiteralPath $local
    foreach ($broken in @('"x"', '{"plugins":5,"mcp":"engram"}', '{"plugins":[{"a":1},"gone@m"]}')) {
      $json = Read-TestJson $local
      $json['installed'] = $broken | ConvertFrom-Json -AsHashtable
      Write-TestJson $local $json
      (Invoke-Poly $sb @('doctor', '-Offline')).ExitCode | Should -Be 0 -Because $broken
    }
    Set-Content -LiteralPath $local -Value $saved -NoNewline
  }

  It 'points out what the repository dropped, and removes nothing without -Prune' {
    $settings = Read-TestJson $settingsFile
    $settings['enabledPlugins'].Remove('gone@m')
    Write-TestJson $settingsFile $settings
    $mcp = Read-TestJson $mcpFile
    $mcp['mcpServers'].Remove('codegraph')
    Write-TestJson $mcpFile $mcp
    $run = Invoke-Poly $sb @('install')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'no longer in the repository: plugin gone@m \(use -Prune to remove it\)'
    $run.Text | Should -Match 'no longer in the repository: mcp codegraph \(use -Prune to remove it\)'
    $run.Text | Should -Not -Match 'mine@x'
    (Read-TestJson $installedFile)['plugins'].Keys | Should -Contain 'gone@m'
    (Read-TestJson $claudeJson)['mcpServers'].Keys | Should -Contain 'codegraph'
  }

  It 'counts them as differences in doctor' {
    $doctor = Invoke-Poly $sb @('doctor', '-Offline')
    $doctor.ExitCode | Should -Be 1
    $doctor.Text | Should -Match 'no longer in the repository: plugin gone@m'
    $doctor.Text | Should -Match 'no longer in the repository: mcp codegraph'
    $doctor.Text | Should -Match 'poly extras plugin:mine@x'
  }

  It 'removes nothing with -Prune -DryRun' {
    (Invoke-Poly $sb @('install', '-Prune', '-DryRun')).ExitCode | Should -Be 0
    (Read-TestJson $installedFile)['plugins'].Keys | Should -Contain 'gone@m'
    (Read-TestJson $claudeJson)['mcpServers'].Keys | Should -Contain 'codegraph'
  }

  It 'removes them with -Prune, after a backup, and leaves the rest' {
    $run = Invoke-Poly $sb @('install', '-Prune')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    Get-Content $sb.Log | Should -Contain 'plugin uninstall gone@m --scope user --keep-data'
    $plugins = (Read-TestJson $installedFile)['plugins'].Keys
    $plugins | Should -Not -Contain 'gone@m'
    $plugins | Should -Contain 'keep@m'
    $plugins | Should -Contain 'mine@x'
    (Read-TestJson $claudeJson)['mcpServers'].Keys | Should -Not -Contain 'codegraph'
    $copies = @(Get-ChildItem -Recurse -Force -File (Join-Path $sb.Home 'backups') | Where-Object { $_.Name -match '^\.claude(-\d+)?\.json$' })
    @($copies | Where-Object { (Read-TestJson $_.FullName)['mcpServers'].Contains('codegraph') }).Count | Should -BeGreaterThan 0
    $installed = (Read-TestJson (Join-Path $sb.Repo 'poly.local.json'))['installed']
    @($installed['plugins']) | Should -Be @('keep@m')
    @($installed['mcp']) | Should -Not -Contain 'codegraph'
    (Invoke-Poly $sb @('doctor', '-Offline')).ExitCode | Should -Be 0
  }

}

Describe 'skills made by hand and skills the repository dropped' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'own-skills')
    $local = Join-Path $sb.Repo 'poly.local.json'
    function Add-File([string] $Relative, [string] $Text = 'mine') {
      $path = Join-Path $sb.Home $Relative
      New-Item -ItemType Directory -Force -Path (Split-Path -Parent $path) | Out-Null
      Set-Content -LiteralPath $path -Value $Text
    }
    # A skill made by hand, and a folder under skills/ that is not a skill, both there before poly's first install.
    Add-File 'skills/mine/SKILL.md' "---`nname: mine`ndescription: Mine`n---"
    Add-File 'skills/notes/todo.md'
    $first = Invoke-Poly $sb @('install')
  }

  It 'records the repository and catalog skills it installs, and never one made by hand' {
    $first.ExitCode | Should -Be 0 -Because $first.Text
    $skills = @((Read-TestJson $local)['installed']['skills'])
    foreach ($name in 'own-one', 'own-two', 'demo') { $skills | Should -Contain $name }
    $skills | Should -Not -Contain 'mine'
    $skills | Should -Not -Contain 'notes'
    $skills | Should -Not -Contain '_shared'
  }

  It 'leaves folders it does not manage out of install and doctor, even with -Prune' {
    $first.Text | Should -Not -Match 'only on this machine: skills/(mine|notes)/'
    $doctor = Invoke-Poly $sb @('doctor', '-Offline')
    $doctor.Text | Should -Not -Match 'only on this machine: skills/(mine|notes)/'
    $doctor.Text | Should -Match 'skill\s+mine'
    $run = Invoke-Poly $sb @('install', '-Prune')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    Join-Path $sb.Home 'skills/mine/SKILL.md' | Should -Exist
    Join-Path $sb.Home 'skills/notes/todo.md' | Should -Exist
    @((Read-TestJson $local)['installed']['skills']) | Should -Not -Contain 'mine'
  }

  It 'still points out and prunes a stray file among the files it manages' {
    Add-File 'agents/stray.md'
    Add-File 'skills/own-one/stray.md'
    $run = Invoke-Poly $sb @('install')
    $run.Text | Should -Match 'only on this machine: agents/stray.md \(use -Prune to delete it\)'
    $run.Text | Should -Match 'only on this machine: skills/own-one/stray.md \(use -Prune to delete it\)'
    (Invoke-Poly $sb @('doctor', '-Offline')).Text | Should -Match 'only on this machine: skills/own-one/stray.md'
    (Invoke-Poly $sb @('install', '-Prune')).ExitCode | Should -Be 0
    Join-Path $sb.Home 'agents/stray.md' | Should -Not -Exist
    Join-Path $sb.Home 'skills/own-one/stray.md' | Should -Not -Exist
  }

  It 'records a skill the repository adds once a record exists' {
    $dir = Join-Path $sb.Repo 'claude/skills/added'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    Set-Content -LiteralPath (Join-Path $dir 'SKILL.md') -Value "---`nname: added`ndescription: Added`n---"
    (Invoke-Poly $sb @('install')).ExitCode | Should -Be 0
    @((Read-TestJson $local)['installed']['skills']) | Should -Contain 'added'
  }

  It 'points out the repository and catalog skills it installed that the repository dropped' {
    Remove-Item -Recurse -Force -LiteralPath (Join-Path $sb.Repo 'claude/skills/own-two')
    Write-TestJson (Join-Path $sb.Repo 'manifest/skills.json') ([ordered]@{ skills = @() })
    $run = Invoke-Poly $sb @('install')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'no longer in the repository: skill own-two \(use -Prune to remove it\)'
    $run.Text | Should -Match 'no longer in the repository: skill demo \(use -Prune to remove it\)'
    $run.Text | Should -Not -Match 'only on this machine: skills/own-two/'
    $run.Text | Should -Not -Match 'no longer in the repository: skill mine'
    Join-Path $sb.Home 'skills/own-two/SKILL.md' | Should -Exist
    $doctor = Invoke-Poly $sb @('doctor', '-Offline')
    $doctor.Text | Should -Match 'no longer in the repository: skill own-two'
    $doctor.ExitCode | Should -Not -Be 0
  }

  It 'moves them to the backups with -Prune, and leaves the skills made by hand' {
    $run = Invoke-Poly $sb @('install', '-Prune')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    foreach ($name in 'own-two', 'demo') {
      Join-Path $sb.Home "skills/$name" | Should -Not -Exist
      @(Get-ChildItem -Recurse -Force -Filter 'SKILL.md' (Join-Path $sb.Home 'backups') | Where-Object { $_.Directory.Name -eq $name }) | Should -Not -BeNullOrEmpty
    }
    Join-Path $sb.Home 'skills/mine/SKILL.md' | Should -Exist
    $skills = @((Read-TestJson $local)['installed']['skills'])
    $skills | Should -Not -Contain 'own-two'
    $skills | Should -Not -Contain 'demo'
    $skills | Should -Contain 'own-one'
    (Invoke-Poly $sb @('doctor', '-Offline')).ExitCode | Should -Be 0
  }
}

Describe 'the skills record: installing, removing by name, and a move that fails' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'record-edges')
    $local = Join-Path $sb.Repo 'poly.local.json'
    function Get-Recorded { return @((Read-TestJson $local)['installed']['skills']) }
    function Set-Recorded([string[]] $Names) {
      $json = Read-TestJson $local
      $json['installed']['skills'] = $Names
      Write-TestJson $local $json
    }
    $first = Invoke-Poly $sb @('install', '-SkipPlugins')
  }

  It 'records a catalog skill as soon as install installs it' {
    $first.ExitCode | Should -Be 0 -Because $first.Text
    Set-Recorded @(Get-Recorded | Where-Object { $_ -ne 'demo' })
    Remove-Item -Recurse -Force -LiteralPath (Join-Path $sb.Home 'skills/demo')
    $run = Invoke-Poly $sb @('install', '-SkipPlugins')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    Join-Path $sb.Home 'skills/demo/SKILL.md' | Should -Exist
    Get-Recorded | Should -Contain 'demo'
  }

  It 'forgets an extra removed by name, so a folder of yours made later with that name is never pruned' {
    Write-TestJson (Join-Path $sb.Repo 'manifest/skills.json') ([ordered]@{ skills = @() })
    $run = Invoke-Poly $sb @('extras', 'skill:demo')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    Join-Path $sb.Home 'skills/demo' | Should -Not -Exist
    Get-Recorded | Should -Not -Contain 'demo'
    $mine = Join-Path $sb.Home 'skills/demo'
    New-Item -ItemType Directory -Force -Path $mine | Out-Null
    Set-Content -LiteralPath (Join-Path $mine 'SKILL.md') -Value "---`nname: demo`ndescription: Mine`n---"
    $run = Invoke-Poly $sb @('install', '-SkipPlugins', '-Prune')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Not -Match 'skill demo'
    Join-Path $mine 'SKILL.md' | Should -Exist
  }

  It 'reports a skill it cannot move to the backups, goes on to the next one, and exits 1' {
    foreach ($name in 'own-one', 'own-two') { Remove-Item -Recurse -Force -LiteralPath (Join-Path $sb.Repo "claude/skills/$name") }
    # A file where the backups' skills folder would go makes every move fail. The run's stamp
    # is not known in advance, so every second ahead is taken.
    $skills = Join-Path $sb.Home 'skills'
    $relative = [IO.Path]::GetRelativePath([Environment]::GetFolderPath('UserProfile'), $skills)
    if ([IO.Path]::IsPathRooted($relative) -or $relative.StartsWith('..')) {
      $relative = 'outside-home/' + ([IO.Path]::GetFullPath($skills).Replace(':', '').TrimStart('\', '/'))
    }
    $start = Get-Date
    foreach ($second in 0..60) {
      $blocker = Join-Path $sb.Home "backups/poly-$($start.AddSeconds($second).ToString('yyyyMMdd-HHmmss'))/$relative"
      # An earlier step in the same second may have backed up a skill there already.
      if (Test-Path -LiteralPath $blocker -PathType Container) { Remove-Item -Recurse -Force -LiteralPath $blocker }
      New-Item -ItemType Directory -Force -Path (Split-Path -Parent $blocker) | Out-Null
      Set-Content -LiteralPath $blocker -Value 'not a folder'
    }
    $run = Invoke-Poly $sb @('install', '-SkipPlugins', '-Prune')
    $run.ExitCode | Should -Be 1 -Because $run.Text
    $run.Text | Should -Match 'could not move skill own-one to the backups'
    $run.Text | Should -Match 'could not move skill own-two to the backups'
    # Said once each, and still recorded, so the next install -Prune tries again.
    $run.Text | Should -Not -Match 'is still here'
    $run.Text | Should -Not -Match 'removed skill'
    foreach ($name in 'own-one', 'own-two') {
      Join-Path $sb.Home "skills/$name/SKILL.md" | Should -Exist
      Get-Recorded | Should -Contain $name
    }
    Join-Path $sb.Home 'skills/demo/SKILL.md' | Should -Exist
  }
}

Describe 'the install record' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'record')
    $settingsFile = Join-Path $sb.Repo 'manifest/settings.json'
    $installedFile = Join-Path $sb.Home 'plugins/installed_plugins.json'
    $localFile = Join-Path $sb.Repo 'poly.local.json'
    $settings = Read-TestJson $settingsFile
    $settings['enabledPlugins'] = [ordered]@{ 'old@m' = $true; 'stuck@m' = $true }
    Write-TestJson $settingsFile $settings
    # Both installed by a poly that kept no record yet.
    Write-TestJson $installedFile ([ordered]@{ version = 2; plugins = [ordered]@{
          'old@m' = @([ordered]@{ scope = 'user'; installPath = 'x' })
          'stuck@m' = @([ordered]@{ scope = 'user'; installPath = 'x' })
        } })
  }

  It 'leaves the plugins unrecorded with -SkipPlugins, and records them on the next full install' {
    (Invoke-Poly $sb @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    $record = (Read-TestJson $localFile)['installed']
    $record.Contains('plugins') | Should -BeFalse
    @($record['mcp']) | Should -Contain 'engram'
    (Invoke-Poly $sb @('install')).ExitCode | Should -Be 0
    @((Read-TestJson $localFile)['installed']['plugins']) | Should -Be @('old@m', 'stuck@m')
  }

  It 'records a plugin as soon as install installs it' {
    $settings = Read-TestJson $settingsFile
    $settings['enabledPlugins']['new@m'] = $true
    Write-TestJson $settingsFile $settings
    (Invoke-Poly $sb @('install')).ExitCode | Should -Be 0
    Get-Content $sb.Log | Should -Contain 'plugin install new@m'
    @((Read-TestJson $localFile)['installed']['plugins']) | Should -Contain 'new@m'
  }

  It 'exits 1 when -Prune cannot remove what the repository dropped' {
    $settings = Read-TestJson $settingsFile
    $settings['enabledPlugins'].Remove('stuck@m')
    $settings['enabledPlugins'].Remove('old@m')
    Write-TestJson $settingsFile $settings
    $run = Invoke-Poly $sb @('install', '-Prune')
    $run.ExitCode | Should -Be 1 -Because $run.Text
    $run.Text | Should -Match 'stuck@m is still here'
    (Read-TestJson $installedFile)['plugins'].Keys | Should -Not -Contain 'old@m'
  }

  It 'records in a project only what is installed for the project' {
    $project = Join-Path $TestDrive 'record/app'
    New-Item -ItemType Directory -Force -Path $project | Out-Null
    (Invoke-Poly $sb @('install', '-Project', $project)).ExitCode | Should -Be 0
    # new@m is installed for the user, not for the project.
    @((Read-TestJson (Join-Path $project '.claude/poly.local.json'))['installed']['plugins']) | Should -Not -Contain 'new@m'
  }

  It 'records a server it adds to a project once .mcp.json holds it' {
    $project = Join-Path $TestDrive 'record/app'
    $mcpFile = Join-Path $sb.Repo 'manifest/mcp.json'
    $mcp = Read-TestJson $mcpFile
    $mcp['mcpServers']['later'] = [ordered]@{ type = 'http'; url = 'https://example.com/later' }
    Write-TestJson $mcpFile $mcp
    (Invoke-Poly $sb @('install', '-SkipPlugins', '-Project', $project)).ExitCode | Should -Be 0
    (Read-TestJson (Join-Path $project '.mcp.json'))['mcpServers'].Keys | Should -Contain 'later'
    @((Read-TestJson (Join-Path $project '.claude/poly.local.json'))['installed']['mcp']) | Should -Contain 'later'
  }

  It 'keeps the record an upgrade wrote when the models menu saves in the same menu session' {
    $sb2 = New-PolySandbox (Join-Path $TestDrive 'record-upgrade')
    # The sandbox's repository as a clone, so upgrade can pull (nothing new) and install.
    $remote = Join-Path $TestDrive 'record-upgrade/remote.git'
    Invoke-TestGit $sb2.Repo @('init', '-q') | Out-Null
    Invoke-TestGit $sb2.Repo @('add', '-A') | Out-Null
    Invoke-TestGit $sb2.Repo @('commit', '-q', '-m', 'sandbox') | Out-Null
    Invoke-TestGit $TestDrive @('clone', '-q', '--bare', $sb2.Repo, $remote) | Out-Null
    Invoke-TestGit $sb2.Repo @('remote', 'add', 'origin', $remote) | Out-Null
    Invoke-TestGit $sb2.Repo @('fetch', '-q', 'origin') | Out-Null
    $branch = "$(Invoke-TestGit $sb2.Repo @('rev-parse', '--abbrev-ref', 'HEAD'))".Trim()
    Invoke-TestGit $sb2.Repo @('branch', '-q', '-u', "origin/$branch") | Out-Null
    # Main menu: Update poly, back to the menu, then Subagent models, keep the preset, back, quit.
    $keys = Join-Keys @('Down', 2, 'Enter', 'Enter', 'Down', 'Enter', 'Enter', 'Enter', 'Escape')
    $run = Invoke-Poly $sb2 -Environment @{ POLYMATE_KEYS = $keys; POLYMATE_LINES = '40'; POLYMATE_COLUMNS = '100' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'Restart Claude Code so it reads the new models'
    $saved = Read-TestJson (Join-Path $sb2.Repo 'poly.local.json')
    $saved.Contains('installed') | Should -BeTrue -Because $run.Text
    @($saved['installed']['mcp']) | Should -Contain 'engram'
  }
}

Describe 'update poly' {
  It 'says the branch follows no remote branch, instead of blaming local changes' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'upgrade-no-upstream')
    Invoke-TestGit $sb.Repo @('init', '-q') | Out-Null
    Invoke-TestGit $sb.Repo @('add', '-A') | Out-Null
    Invoke-TestGit $sb.Repo @('commit', '-q', '-m', 'sandbox') | Out-Null
    Invoke-TestGit $sb.Repo @('switch', '-q', '-c', 'feat/local-only') | Out-Null
    $run = Invoke-Poly $sb @('upgrade')
    $run.ExitCode | Should -Be 1 -Because $run.Text
    $run.Text | Should -Match "on branch feat/local-only, which follows no remote branch"
    $run.Text | Should -Match 'git -C .+ switch main'
    $run.Text | Should -Not -Match 'commit or stash'
    $run.Text | Should -Not -Match 'There is no tracking information'
  }

  It 'points at git''s own message when a pull with an upstream fails' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'upgrade-diverged')
    $remote = Join-Path $TestDrive 'upgrade-diverged/remote.git'
    Invoke-TestGit $sb.Repo @('init', '-q') | Out-Null
    Invoke-TestGit $sb.Repo @('add', '-A') | Out-Null
    Invoke-TestGit $sb.Repo @('commit', '-q', '-m', 'sandbox') | Out-Null
    Invoke-TestGit $TestDrive @('clone', '-q', '--bare', $sb.Repo, $remote) | Out-Null
    Invoke-TestGit $sb.Repo @('remote', 'add', 'origin', $remote) | Out-Null
    Invoke-TestGit $sb.Repo @('fetch', '-q', 'origin') | Out-Null
    $branch = "$(Invoke-TestGit $sb.Repo @('rev-parse', '--abbrev-ref', 'HEAD'))".Trim()
    Invoke-TestGit $sb.Repo @('branch', '-q', '-u', "origin/$branch") | Out-Null
    # The remote moves on, and so does the local branch: no fast-forward is possible.
    $other = Join-Path $TestDrive 'upgrade-diverged/other'
    Invoke-TestGit $TestDrive @('clone', '-q', $remote, $other) | Out-Null
    Set-Content (Join-Path $other 'remote.txt') 'r'
    Invoke-TestGit $other @('add', '-A') | Out-Null
    Invoke-TestGit $other @('commit', '-q', '-m', 'remote') | Out-Null
    Invoke-TestGit $other @('push', '-q') | Out-Null
    Set-Content (Join-Path $sb.Repo 'local.txt') 'l'
    Invoke-TestGit $sb.Repo @('add', '-A') | Out-Null
    Invoke-TestGit $sb.Repo @('commit', '-q', '-m', 'local') | Out-Null
    $run = Invoke-Poly $sb @('upgrade')
    $run.ExitCode | Should -Be 1 -Because $run.Text
    $run.Text | Should -Match "could not pull origin/$branch without a merge: local changes or local commits are in the way"
  }
}

Describe 'a copy that ships with an app: POLYMATE_STATE_DIR and POLYMATE_BUNDLED' {
  It 'keeps the choices and the update check in the state folder, creating it, and never in its own folder' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'state-dir')
    $state = Join-Path $TestDrive 'state-dir/app-data/kit'
    $vars = @{ POLYMATE_STATE_DIR = $state }
    $choices = (Invoke-Poly $sb @('api', 'state') -Environment $vars).Text | ConvertFrom-Json -AsHashtable
    $state | Should -Exist
    $wanted = $choices['choices']
    $wanted['persona'] = 'neutral'
    $file = Join-Path $TestDrive 'state-dir/choices.json'
    Write-TestJson $file $wanted
    $run = Invoke-Poly $sb @('api', 'save', $file) -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    ($run.Text | ConvertFrom-Json -AsHashtable)['path'] | Should -Be (Join-Path $state 'poly.local.json')
    (Read-TestJson (Join-Path $state 'poly.local.json'))['persona'] | Should -Be 'neutral'
    ((Invoke-Poly $sb @('api', 'state') -Environment $vars).Text | ConvertFrom-Json -AsHashtable)['choices']['persona'] | Should -Be 'neutral'
    $run = Invoke-Poly $sb @('check-updates', '-Offline') -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    Join-Path $state 'poly.cache.json' | Should -Exist
    Join-Path $sb.Repo 'poly.local.json' | Should -Not -Exist
    Join-Path $sb.Repo 'poly.cache.json' | Should -Not -Exist
  }

  It 'starts from the choices in its own folder until the state folder has some, and never writes them' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'state-seed')
    $state = Join-Path $TestDrive 'state-seed/app-data/kit'
    $seed = Join-Path $sb.Repo 'poly.local.json'
    Write-TestJson $seed ([ordered]@{ language = 'en'; persona = 'neutral' })
    $before = [IO.File]::ReadAllText($seed)
    $vars = @{ POLYMATE_STATE_DIR = $state }
    $choices = (Invoke-Poly $sb @('api', 'state') -Environment $vars).Text | ConvertFrom-Json -AsHashtable
    $choices['choices']['persona'] | Should -Be 'neutral'
    $file = Join-Path $TestDrive 'state-seed/choices.json'
    Write-TestJson $file $choices['choices']
    (Invoke-Poly $sb @('api', 'save', $file) -Environment $vars).ExitCode | Should -Be 0
    $saved = Read-TestJson (Join-Path $state 'poly.local.json')
    $saved['persona'] | Should -Be 'neutral'
    $saved['language'] | Should -Be 'en'
    [IO.File]::ReadAllText($seed) | Should -Be $before
  }

  It 'refuses to pull the folder of a bundled copy, and its update check never fetches it' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'bundled')
    $remote = Join-Path $TestDrive 'bundled/remote.git'
    Invoke-TestGit $sb.Repo @('init', '-q') | Out-Null
    Invoke-TestGit $sb.Repo @('add', '-A') | Out-Null
    Invoke-TestGit $sb.Repo @('commit', '-q', '-m', 'sandbox') | Out-Null
    Invoke-TestGit $TestDrive @('clone', '-q', '--bare', $sb.Repo, $remote) | Out-Null
    Invoke-TestGit $sb.Repo @('remote', 'add', 'origin', $remote) | Out-Null
    Invoke-TestGit $sb.Repo @('fetch', '-q', 'origin') | Out-Null
    $branch = "$(Invoke-TestGit $sb.Repo @('rev-parse', '--abbrev-ref', 'HEAD'))".Trim()
    Invoke-TestGit $sb.Repo @('branch', '-q', '-u', "origin/$branch") | Out-Null
    # The remote moves on: a pull or a fetch would bring that commit.
    $other = Join-Path $TestDrive 'bundled/other'
    Invoke-TestGit $TestDrive @('clone', '-q', $remote, $other) | Out-Null
    Set-Content (Join-Path $other 'remote.txt') 'r'
    Invoke-TestGit $other @('add', '-A') | Out-Null
    Invoke-TestGit $other @('commit', '-q', '-m', 'remote') | Out-Null
    Invoke-TestGit $other @('push', '-q') | Out-Null
    $head = "$(Invoke-TestGit $sb.Repo @('rev-parse', 'HEAD'))".Trim()
    $tracked = "$(Invoke-TestGit $sb.Repo @('rev-parse', '@{u}'))".Trim()
    $state = Join-Path $TestDrive 'bundled/app-data/kit'
    $vars = @{ POLYMATE_STATE_DIR = $state; POLYMATE_BUNDLED = '1' }
    $run = Invoke-Poly $sb @('upgrade') -Environment $vars
    $run.ExitCode | Should -Be 1 -Because $run.Text
    $run.Text | Should -Match 'ships with the app and updates with it'
    $es = Invoke-Poly $sb @('upgrade') -Environment ($vars + @{ POLYMATE_LANG = 'es' })
    $es.Text | Should -Match 'se actualiza con ella'
    Write-TestJson (Join-Path $sb.Repo 'manifest/tools.json') ([ordered]@{ tools = @() })
    $run = Invoke-Poly $sb @('check-updates') -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    (Read-TestJson (Join-Path $state 'poly.cache.json'))['poly']['behind'] | Should -BeNullOrEmpty
    "$(Invoke-TestGit $sb.Repo @('rev-parse', 'HEAD'))".Trim() | Should -Be $head
    "$(Invoke-TestGit $sb.Repo @('rev-parse', '@{u}'))".Trim() | Should -Be $tracked
  }
}

Describe 'old backups' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'old-backups')
    Invoke-Poly $sb @('install', '-SkipPlugins') | Out-Null
    $backups = Join-Path $sb.Home 'backups'
  }

  It 'keeps the 10 newest poly backups and the first one once a run writes one, and leaves other folders alone' {
    Remove-Item -Recurse -Force $backups -ErrorAction SilentlyContinue
    # The three oldest were written before the rename, as float-<time>: they count as poly's.
    foreach ($day in 1..12) {
      $prefix = if ($day -le 3) { 'float' } else { 'poly' }
      New-Item -ItemType Directory -Force -Path (Join-Path $backups ('{0}-202001{1:00}-120000' -f $prefix, $day)) | Out-Null
    }
    # Look-alikes that are not poly's backup folders.
    foreach ($other in 'manual-20200101', 'poly-20200101-120000-old', 'Poly-20000101-000000') { New-Item -ItemType Directory -Force -Path (Join-Path $backups $other) | Out-Null }
    Set-Content -LiteralPath (Join-Path $backups 'poly-19990101-000000') -Value 'a file'
    Edit-PolySection (Join-Path $sb.Home 'CLAUDE.md') 'edited by hand'
    $run = Invoke-Poly $sb @('install', '-SkipPlugins')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'removed 2 old backups'
    $left = @(Get-ChildItem -Directory $backups | ForEach-Object Name)
    @($left | Where-Object { $_ -cmatch '^(poly|float)-\d{8}-\d{6}$' }).Count | Should -Be 11
    foreach ($other in 'manual-20200101', 'poly-20200101-120000-old', 'Poly-20000101-000000') { $left | Should -Contain $other }
    Join-Path $backups 'poly-19990101-000000' | Should -Exist
    # The first one is poly's first run, with the files that run changed.
    $left | Should -Contain 'float-20200101-120000'
    $left | Should -Not -Contain 'float-20200102-120000'
    $left | Should -Not -Contain 'float-20200103-120000'
    $left | Should -Contain 'poly-20200104-120000'
    $left | Should -Contain 'poly-20200112-120000'
  }

  It 'never removes the backup the run just wrote' {
    # Folders stamped later than now (a clock moved back) push this run's folder out of the newest.
    foreach ($n in 1..11) { New-Item -ItemType Directory -Force -Path (Join-Path $backups ('poly-209901{0:00}-120000' -f $n)) | Out-Null }
    Edit-PolySection (Join-Path $sb.Home 'CLAUDE.md') 'edited once more'
    $run = Invoke-Poly $sb @('install', '-SkipPlugins')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $written = [regex]::Match($run.Text, 'Backups go to .*?(poly-\d{8}-\d{6})').Groups[1].Value
    $written | Should -Not -BeNullOrEmpty
    Join-Path $backups $written | Should -Exist
  }

  It 'removes none when the run wrote no backup' {
    foreach ($day in 1..5) { New-Item -ItemType Directory -Force -Path (Join-Path $backups ('poly-201901{0:00}-120000' -f $day)) | Out-Null }
    (Invoke-Poly $sb @('doctor', '-Offline')).ExitCode | Should -Be 0
    @(Get-ChildItem -Directory $backups | Where-Object Name -like 'poly-2019*').Count | Should -Be 5
  }

  It 'removes none when an earlier run in the same second made the folder' {
    # Folders named for the next seconds, as a run that just ended would leave its own.
    $now = Get-Date
    foreach ($s in 0..20) { New-Item -ItemType Directory -Force -Path (Join-Path $backups ('poly-' + $now.AddSeconds($s).ToString('yyyyMMdd-HHmmss'))) | Out-Null }
    $count = @(Get-ChildItem -Directory $backups).Count
    (Invoke-Poly $sb @('doctor', '-Offline')).ExitCode | Should -Be 0
    @(Get-ChildItem -Directory $backups).Count | Should -Be $count
  }

  It 'removes none with -DryRun' {
    Edit-PolySection (Join-Path $sb.Home 'CLAUDE.md') 'edited again'
    (Invoke-Poly $sb @('install', '-SkipPlugins', '-DryRun')).ExitCode | Should -Be 0
    @(Get-ChildItem -Directory $backups | Where-Object Name -like 'poly-2019*').Count | Should -Be 5
  }
}

Describe 'list: the hint to choose' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'list-hint')
    $local = Join-Path $sb.Repo 'poly.local.json'
    $hint = 'everything in the repository is selected'
  }

  It 'shows it without poly.local.json' {
    (Invoke-Poly $sb @('list', '-Offline')).Text | Should -Match "$hint\. Run poly setup to choose\."
  }

  It 'still shows it when poly.local.json holds only a skill update and the language' {
    Write-TestJson $local ([ordered]@{ language = 'en'; skillRefs = [ordered]@{ demo = [ordered]@{ ref = $sb.Refs[2]; base = $sb.Refs[0] } } })
    (Invoke-Poly $sb @('list', '-Offline')).Text | Should -Match $hint
  }

  It 'leaves it out once something is chosen' {
    Write-TestJson $local ([ordered]@{ skills = [ordered]@{ demo = $false } })
    (Invoke-Poly $sb @('list', '-Offline')).Text | Should -Not -Match $hint
  }
}

Describe 'backups: the .md files poly saved' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'list-backups')
    $backups = Join-Path $sb.Home 'backups'
    function Add-Backup([string] $Relative) {
      $path = Join-Path $backups $Relative
      New-Item -ItemType Directory -Force -Path (Split-Path -Parent $path) | Out-Null
      Set-Content -LiteralPath $path -Value 'saved'
      return (Resolve-Path -LiteralPath $path).Path
    }
  }

  It 'says there are none yet' {
    $run = Invoke-Poly $sb @('backups')
    $run.ExitCode | Should -Be 0
    $run.Text | Should -Match 'none yet'
  }

  It 'lists each poly backup, newest first, with the full path of every .md file in it' {
    $first = Add-Backup 'poly-20200101-120000/.claude/CLAUDE.md'
    $agent = Add-Backup 'poly-20200101-120000/.claude/agents/gentle-ai-worker.md'
    $style = Add-Backup 'poly-20200105-090000/.claude/output-styles/gentleman.md'
    Add-Backup 'poly-20200105-090000/.claude/settings.json' | Out-Null
    Add-Backup 'poly-20200103-120000/.claude/settings.json' | Out-Null
    Add-Backup 'manual-20200101/notes.md' | Out-Null
    $run = Invoke-Poly $sb @('backups')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    foreach ($path in $first, $agent, $style) { $run.Text | Should -Match ([regex]::Escape($path)) }
    $run.Text | Should -Not -Match 'settings\.json|notes\.md'
    $run.Text | Should -Match '2020-01-01 12:00:00 +\(poly.s first run, always kept\)'
    $run.Text | Should -Match '2020-01-03 12:00:00\s+no \.md files'
    $run.Text.IndexOf('2020-01-05 09:00:00') | Should -BeLessThan $run.Text.IndexOf('2020-01-03 12:00:00')
    $run.Text.IndexOf('2020-01-03 12:00:00') | Should -BeLessThan $run.Text.IndexOf('2020-01-01 12:00:00')
  }

  It 'marks the first one even with no .md files, and names a folder whose date is impossible' {
    New-Item -ItemType Directory -Force -Path (Join-Path $backups 'poly-20191231-000000') | Out-Null
    $odd = Add-Backup 'poly-20201340-000000/.claude/CLAUDE.md'
    $run = Invoke-Poly $sb @('backups')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match '2019-12-31 00:00:00 +\(poly.s first run, always kept\) +no \.md files'
    $run.Text | Should -Match 'poly-20201340-000000'
    $run.Text | Should -Match ([regex]::Escape($odd))
  }

  It 'is in the menu' {
    (Invoke-Poly $sb -Environment @{ POLYMATE_KEYS = 'Escape' }).Text | Should -Match 'CLAUDE.md and backups'
  }
}

Describe 'optimize: your part of CLAUDE.md, with Claude' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'optimize')
    $file = Join-Path $sb.Home 'CLAUDE.md'
    $prompt = Join-Path $sb.Root 'prompt.txt'
    Invoke-Poly $sb @('install', '-SkipPlugins') | Out-Null
    $reply = '{"text":"# My rules\n- Use tabs.","conflicts":["Always commit after each change vs Never commit unless the user asks: they disagree on committing."]}'
    function Invoke-Optimize([string] $Keys, [hashtable] $More = @{}) {
      $environment = @{ POLYMATE_TEST_CLAUDE_REPLY = $reply; POLYMATE_TEST_CLAUDE_PROMPT = $prompt; POLYMATE_KEYS = $Keys }
      foreach ($key in $More.Keys) { $environment[$key] = $More[$key] }
      return Invoke-Poly $sb @('optimize') -Environment $environment
    }
  }

  It 'has nothing to do while your part is empty, and calls no Claude' {
    $run = Invoke-Optimize ''
    $run.ExitCode | Should -Be 0
    $run.Text | Should -Match 'nothing of yours to optimize'
    (Get-Content $sb.Log) -join "`n" | Should -Not -Match '(?m)^-p '
  }

  It "says it uses your Claude account's usage, and -DryRun calls no Claude and changes nothing" {
    Add-Content -LiteralPath $file -Value "# My rules`nAlways use tabs.`nPlease, always use tabs.`nAlways commit after each change."
    $before = Get-Content -Raw $file
    $run = Invoke-Poly $sb @('optimize', '-DryRun')
    $run.ExitCode | Should -Be 0
    $run.Text | Should -Match "uses your Claude account's usage"
    (Get-Content $sb.Log) -join "`n" | Should -Not -Match '(?m)^-p '
    Get-Content -Raw $file | Should -BeExactly $before
  }

  It 'shows the changes and the clashes with poly, and keeps your file when you say no' {
    $before = Get-Content -Raw $file
    $run = Invoke-Optimize 'Enter'
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match "uses your Claude account's usage"
    (Get-Content $sb.Log) -join "`n" | Should -Match '(?m)^-p --model sonnet --tools +--strict-mcp-config --no-session-persistence$'
    $sent = Get-Content -Raw $prompt
    $sent | Should -Match 'Please, always use tabs\.'
    $sent | Should -Match '## Engram memory'
    $run.Text | Should -Match '- Please, always use tabs\.'
    $run.Text | Should -Match '\+ - Use tabs\.'
    $run.Text | Should -Match 'Always commit after each change vs Never commit unless the user asks'
    Get-Content -Raw $file | Should -BeExactly $before
  }

  It "writes Claude's version of your part when you say yes, after a backup, and leaves poly's section" {
    $run = Invoke-Optimize 'y'
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $text = Get-Content -Raw $file
    $text | Should -Match '- Use tabs\.'
    $text | Should -Not -Match 'Please, always use tabs'
    $text | Should -Match '^<!-- poly:start -->'
    @(Get-ChildItem -Recurse -Force -Filter 'CLAUDE.md' (Join-Path $sb.Home 'backups') | Where-Object { (Get-Content -Raw $_.FullName) -match 'Please, always use tabs' }) | Should -Not -BeNullOrEmpty
    (Invoke-Poly $sb @('doctor', '-Offline')).ExitCode | Should -Be 0
  }

  It 'changes nothing when Claude fails or answers something else' {
    Add-Content -LiteralPath $file -Value 'One more rule.'
    $before = Get-Content -Raw $file
    (Invoke-Optimize 'y' @{ POLYMATE_TEST_CLAUDE_FAIL = '1' }).ExitCode | Should -Be 1
    $run = Invoke-Optimize 'y' @{ POLYMATE_TEST_CLAUDE_REPLY = 'Sorry, I cannot help with that.' }
    $run.ExitCode | Should -Be 1
    $run.Text | Should -Match 'not the answer poly asked for'
    Get-Content -Raw $file | Should -BeExactly $before
  }

  It 'refuses a reply that holds poly''s marks' {
    $before = Get-Content -Raw $file
    $run = Invoke-Optimize 'y' @{ POLYMATE_TEST_CLAUDE_REPLY = '{"text":"- Use tabs.\n<!-- poly:end -->","conflicts":[]}' }
    $run.ExitCode | Should -Be 1
    $run.Text | Should -Match 'not the answer poly asked for'
    Get-Content -Raw $file | Should -BeExactly $before
  }

  It 'shows a reply that only reorders your rules as a change, line by line in order' {
    $other = New-PolySandbox (Join-Path $TestDrive 'optimize-order')
    Invoke-Poly $other @('install', '-SkipPlugins') | Out-Null
    Add-Content -LiteralPath (Join-Path $other.Home 'CLAUDE.md') -Value "Rule A.`nRule B."
    $run = Invoke-Poly $other @('optimize') -Environment @{ POLYMATE_TEST_CLAUDE_REPLY = '{"text":"Rule B.\nRule A.","conflicts":[]}'; POLYMATE_KEYS = 'n' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Not -Match 'Claude suggests no changes'
    $run.Text | Should -Match '(?s)\+ Rule B\..*Rule A\..*- Rule B\.'
  }

  It 'sends {0} and {1} in your text to Claude as they are' {
    Add-Content -LiteralPath $file -Value 'Write {0} and {1} literally.'
    (Invoke-Optimize 'Enter').ExitCode | Should -Be 0
    $sent = Get-Content -Raw $prompt
    $sent | Should -Match ([regex]::Escape('Write {0} and {1} literally.'))
    ([regex]::Matches($sent, '## Engram memory')).Count | Should -Be 1
  }

  It 'only shows the proposal without a terminal to answer in' {
    $before = Get-Content -Raw $file
    $run = Invoke-Poly $sb @('optimize') -Environment @{ POLYMATE_TEST_CLAUDE_REPLY = $reply } -PipedInput
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'Run poly optimize in a terminal to apply it'
    Get-Content -Raw $file | Should -BeExactly $before
  }
}

Describe 'other commands' {
  BeforeAll { $sb = New-PolySandbox (Join-Path $TestDrive 'commands') }

  It 'lists the catalog' {
    $run = Invoke-Poly $sb @('list', '-Offline')
    $run.ExitCode | Should -Be 0
    $run.Text | Should -Match 'demo\s+missing'
  }

  It 'shows the tools' {
    (Invoke-Poly $sb @('tools', '-Offline')).ExitCode | Should -Be 0
  }

  It 'names the poly commands when the menu has no terminal' {
    $run = Invoke-Poly $sb -PipedInput
    $run.ExitCode | Should -Be 2
    $run.Text | Should -Match 'The menu needs a terminal\. Run poly install, doctor, export or list instead\.'
  }

  It 'rejects an unknown command' {
    (Invoke-Poly $sb @('nope')).ExitCode | Should -Not -Be 0
  }

  It 'writes the poly command, and exits 3 when its folder is not on PATH' {
    (Invoke-Poly $sb @('link')).ExitCode | Should -Be 3
    $name = if ($IsWindows) { 'poly.cmd' } else { 'poly' }
    Join-Path $sb.Bin $name | Should -Exist
  }
}

Describe 'Gentle Shell: the same skills and agents for both engines' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'gentle')
    $package = Join-Path $TestDrive 'gentle/gentle-pi'
    New-GentlePackage $package
    $gentle = Join-Path $TestDrive 'gentle/gentle-home'
    # A context7 server set up in Gentle Shell by hand: install leaves it as it is.
    Write-TestJson (Join-Path $gentle 'mcp.json') ([ordered]@{ mcpServers = [ordered]@{ context7 = [ordered]@{ command = 'npx'; args = @('mine') } } })
    $vars = @{ POLYMATE_GENTLE_PACKAGE = $package; POLYMATE_GENTLE_DIR = $gentle }
    $local = Join-Path $sb.Repo 'poly.local.json'
    $install = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars
  }

  It 'installs without errors' {
    $install.ExitCode | Should -Be 0 -Because $install.Text
  }

  It "copies Gentle Shell's version of its skills into the Claude Code folder, each named as its folder, with what they link" {
    foreach ($name in 'branch-pr', 'chained-pr', 'cognitive-doc-design', 'comment-writer', 'design', 'gentle-ui-design', 'issue-creation', 'judgment-day', 'skill-creator', 'skill-improver', 'tui-design', 'work-unit-commits') {
      $text = Get-Content -Raw (Join-Path $sb.Home "skills/$name/SKILL.md")
      $text | Should -Match "(?m)^name: $name$"
      $text | Should -Match "Gentle Shell's $name\."
    }
    Get-Content -Raw (Join-Path $sb.Home 'skills/judgment-day/references/prompts-and-formats.md') | Should -Match 'Prompts'
    Get-Content -Raw (Join-Path $sb.Home 'docs/skill-style-guide.md') | Should -Match 'Style guide'
    Join-Path $sb.Home 'skills/skill-registry' | Should -Not -Exist
    @((Read-TestJson $local)['installed']['skills']) | Should -Contain 'judgment-day'
  }

  It "turns Gentle Shell's Judgment Day agents into Claude Code agents, with Claude Code's tool names and this machine's model" {
    $judge = Get-Content -Raw (Join-Path $sb.Home 'agents/jd-judge-a.md')
    $judge | Should -Match '(?m)^name: jd-judge-a$'
    $judge | Should -Match '(?m)^tools: Read, Grep, Glob, Bash$'
    $judge | Should -Match '(?m)^model: opus$'
    $judge | Should -Match '(?m)^effort: high$'
    $judge | Should -Match 'You are jd-judge-a for Gentle AI\.'
    $judge | Should -Not -Match '\*'
    $fix = Get-Content -Raw (Join-Path $sb.Home 'agents/jd-fix-agent.md')
    $fix | Should -Match '(?m)^tools: Read, Grep, Glob, Edit, Write, Bash$'
    $fix | Should -Match '(?m)^model: sonnet$'
    $fix | Should -Match '(?m)^effort: medium$'
  }

  It "puts the catalog skills in Gentle Shell's skills folder too, with their source marker" {
    (Read-TestJson (Join-Path $gentle 'skills/demo/.poly-source.json'))['ref'] | Should -Be $sb.Refs[0]
    Get-Content -Raw (Join-Path $gentle 'skills/demo/SKILL.md') | Should -Match 'Version A'
  }

  It "adds the MCP servers to Gentle Shell's mcp.json without Claude Code's own keys, leaves one it already lists, and skips engram, which Gentle Shell brings" {
    $servers = (Read-TestJson (Join-Path $gentle 'mcp.json'))['mcpServers']
    $servers['context7']['args'] | Should -Be @('mine')
    $servers['codegraph']['command'] | Should -Be 'codegraph'
    $servers['codegraph']['args'] | Should -Be @('serve', '--mcp')
    $servers['codegraph'].Contains('alwaysLoad') | Should -BeFalse
    $servers.Contains('engram') | Should -BeFalse
  }

  It 'names the copied skills as the Claude Code folder does inside them too' {
    $text = Get-Content -Raw (Join-Path $sb.Home 'skills/skill-improver/SKILL.md')
    $text | Should -Match 'go through skill-creator\.'
    $text | Should -Not -Match 'gentle-ai-'
    $design = Get-Content -Raw (Join-Path $sb.Home 'skills/gentle-ui-design/SKILL.md')
    $design | Should -Match 'follow tui-design\.'
    $design | Should -Not -Match 'gentle-ai-'
    $design | Should -Match 'Pair with `design` when producing artboards: design owns delivery\.'
  }

  It "copies the design skill with the names the app's Claude Code tabs give its tools and command" {
    $text = Get-Content -Raw (Join-Path $sb.Home 'skills/design/SKILL.md')
    $text | Should -Match '(?m)^name: design$'
    $text | Should -Match 'The `/design` commands are optional shortcuts: every action also works through this skill and the `mcp__polymate__design` tool\.
'
    $text | Should -Match '`/design sync` writes'
    $text | Should -Match 'with the `mcp__polymate__design_comments` tool'
    $text | Should -Match '`/design open <slug>` shows'
    $text | Should -Not -Match 'gentle_design|gentle:design|gentle-design|codemode'
  }

  It 'leaves nothing for doctor to report, and changes nothing when it runs again' {
    $doctor = Invoke-Poly $sb @('doctor', '-Offline') -Environment $vars
    $doctor.ExitCode | Should -Be 0 -Because $doctor.Text
    $again = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars
    $again.ExitCode | Should -Be 0
    $again.Text | Should -Not -Match ([regex]::Escape($Arrow))
  }

  It 'makes doctor report a copied skill edited by hand, and install put it back with a backup' {
    Add-Content -LiteralPath (Join-Path $sb.Home 'skills/judgment-day/SKILL.md') -Value 'edited by hand'
    $doctor = Invoke-Poly $sb @('doctor', '-Offline') -Environment $vars
    $doctor.ExitCode | Should -Be 1
    $doctor.Text | Should -Match 'differs: skills/judgment-day'
    (Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars).ExitCode | Should -Be 0
    Get-Content -Raw (Join-Path $sb.Home 'skills/judgment-day/SKILL.md') | Should -Not -Match 'edited by hand'
    @(Get-ChildItem -Recurse -Force -Filter 'SKILL.md' (Join-Path $sb.Home 'backups') | Where-Object { (Get-Content -Raw $_.FullName) -match 'edited by hand' }) | Should -Not -BeNullOrEmpty
  }

  It 'never reports the copied skills and agents as only on this machine, even with -Prune' {
    $run = Invoke-Poly $sb @('install', '-SkipPlugins', '-Prune') -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Not -Match 'only on this machine|no longer in the repository'
    Join-Path $sb.Home 'skills/judgment-day/SKILL.md' | Should -Exist
    Join-Path $sb.Home 'agents/jd-judge-a.md' | Should -Exist
  }

  It 'lists the skills it takes from Gentle Shell among the ones to choose, described by Gentle Shell' {
    $state = (Invoke-Poly $sb @('api', 'state') -Environment $vars).Text | ConvertFrom-Json -AsHashtable
    $skill = @($state['options']['skills'] | Where-Object { $_['name'] -eq 'judgment-day' })
    $skill.Count | Should -Be 1
    $skill[0]['description'] | Should -Match "Gentle Shell's judgment-day"
  }

  It 'says where each skill is installed: in the Claude Code folder, and in Gentle Shell or with it' {
    $installed = {
      $state = (Invoke-Poly $sb @('api', 'state') -Environment $vars).Text | ConvertFrom-Json -AsHashtable
      $byName = @{}
      foreach ($skill in $state['options']['skills']) { $byName[$skill['name']] = $skill['installed'] }
      return $byName
    }
    $now = & $installed
    $now['demo']['claude'] | Should -Be 'ok'
    $now['demo']['gentle'] | Should -Be 'ok'
    $now['judgment-day']['claude'] | Should -Be 'ok'
    $now['judgment-day']['gentle'] | Should -Be 'builtin'
    Add-Content -LiteralPath (Join-Path $sb.Home 'skills/judgment-day/SKILL.md') -Value 'edited by hand'
    (& $installed)['judgment-day']['claude'] | Should -Be 'outdated'
    (Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars).ExitCode | Should -Be 0
    (& $installed)['judgment-day']['claude'] | Should -Be 'ok'
  }

  It 'gives the agents the model preset chosen later' {
    $choices = ((Invoke-Poly $sb @('api', 'state') -Environment $vars).Text | ConvertFrom-Json -AsHashtable)['choices']
    $choices['modelPreset'] = 'performance'
    $file = Join-Path $TestDrive 'gentle/choices.json'
    Write-TestJson $file $choices
    $save = Invoke-Poly $sb @('api', 'save', $file) -Environment $vars
    $save.ExitCode | Should -Be 0 -Because $save.Text
    (Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars).ExitCode | Should -Be 0
    $fix = Get-Content -Raw (Join-Path $sb.Home 'agents/jd-fix-agent.md')
    $fix | Should -Match '(?m)^model: opus$'
    $fix | Should -Match '(?m)^effort: high$'
  }
}

Describe "Gentle Shell: its workflow agents in place of poly's own" {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'gentle-flow')
    $agents = Join-Path $sb.Home 'agents'
    New-Item -ItemType Directory -Force -Path $agents | Out-Null
    # What an older poly installed: its own explorer, worker and verifier.
    foreach ($name in 'odd-explorer', 'odd-worker', 'odd-verify') { Set-Content -LiteralPath (Join-Path $agents "$name.md") -Value "---`nname: $name`n---`nOld $name." }
    # A variable of the user's own in Claude Code's settings.
    Write-TestJson (Join-Path $sb.Home 'settings.json') ([ordered]@{ env = [ordered]@{ MINE = 'kept' } })
    # Gentle Shell as it ships, with Gentle AI's installer.
    $installer = Join-Path $TestDrive 'gentle-flow/installer/gentle-ai.ps1'
    New-GentleAiInstaller $installer
    $install = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer }
    function Get-Env { return (Read-TestJson (Join-Path $sb.Home 'settings.json'))['env'] }
    $preparer = [IO.Path]::GetFullPath((Join-Path $sb.GentlePackage 'scripts/prepare-verifier.mjs'))
    $runner = [IO.Path]::GetFullPath((Join-Path $sb.GentlePackage 'scripts/run-probe.mjs'))
    function Get-Agent([string] $Name) { return [IO.File]::ReadAllText((Join-Path $agents "$Name.md")) }
  }

  It 'installs without warnings' {
    $install.ExitCode | Should -Be 0 -Because $install.Text
    $install.Text | Should -Not -Match ([regex]::Escape([string] [char] 0x26A0))
  }

  It "copies Gentle Shell's explorer, verifier and worker with Claude Code's tool names" {
    Get-Agent 'gentle-ai-explore' | Should -Match '(?m)^tools: Read, Grep, Glob, WebSearch, WebFetch, '
    Get-Agent 'gentle-ai-verify' | Should -Match '(?m)^tools: Read, Grep, Glob, Bash, '
    Get-Agent 'gentle-ai-worker' | Should -Match '(?m)^tools: Read, Grep, Glob, Edit, Write, Bash, mcp__engram__mem_save, '
  }

  It "adds the tools of the MCP servers poly installs that poly's own agents had" {
    Get-Agent 'gentle-ai-explore' | Should -Match '(?m)^tools: [^\n]*, mcp__codegraph__codegraph_explore, mcp__engram__mem_search, mcp__engram__mem_get_observation$'
    Get-Agent 'gentle-ai-worker' | Should -Match '(?m)^tools: [^\n]*, mcp__codegraph__codegraph_explore, mcp__engram__mem_search, mcp__engram__mem_get_observation$'
    Get-Agent 'gentle-ai-verify' | Should -Match '(?m)^tools: Read, Grep, Glob, Bash, mcp__codegraph__codegraph_explore$'
  }

  It "points Claude Code at the helpers Gentle Shell's verifier runs, and keeps your own variables" {
    $env = Get-Env
    $env['GENTLE_PI_VERIFIER_PREPARER'] | Should -Be $preparer
    $env['GENTLE_PI_VERIFIER_PROBE_RUNNER'] | Should -Be $runner
    $env['MINE'] | Should -Be 'kept'
  }

  It 'checks those variables in doctor' {
    $settings = Read-TestJson (Join-Path $sb.Home 'settings.json')
    $settings['env']['GENTLE_PI_VERIFIER_PREPARER'] = 'elsewhere.mjs'
    Write-TestJson (Join-Path $sb.Home 'settings.json') $settings
    $doctor = Invoke-Poly $sb @('doctor', '-Offline')
    $doctor.Text | Should -Match 'settings\.env\.GENTLE_PI_VERIFIER_PREPARER differs'
    $doctor.Text | Should -Not -Match 'GENTLE_PI_VERIFIER_PROBE_RUNNER differs'
    (Invoke-Poly $sb @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    (Get-Env)['GENTLE_PI_VERIFIER_PREPARER'] | Should -Be $preparer
  }

  It 'leaves those variables as they are where Gentle Shell is not given' {
    (Invoke-Poly $sb @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_PACKAGE = $null }).ExitCode | Should -Be 0
    (Get-Env)['GENTLE_PI_VERIFIER_PREPARER'] | Should -Be $preparer
  }

  It 'checks in doctor, even without Gentle Shell, that those variables name files that are there' {
    $moved = New-PolySandbox (Join-Path $TestDrive 'gentle-flow-moved')
    (Invoke-Poly $moved @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    $ok = Invoke-Poly $moved @('doctor', '-Offline') -Environment @{ POLYMATE_GENTLE_PACKAGE = $null }
    $ok.Text | Should -Match 'settings\.env\.GENTLE_PI_VERIFIER_PREPARER'
    $ok.Text | Should -Not -Match 'not there'
    # The package moved, as after a change of Node version.
    $gone = Join-Path $TestDrive 'gentle-flow-moved/gentle-pi-old'
    Rename-Item -LiteralPath $moved.GentlePackage -NewName 'gentle-pi-old'
    $doctor = Invoke-Poly $moved @('doctor', '-Offline') -Environment @{ POLYMATE_GENTLE_PACKAGE = $null }
    $doctor.Text | Should -Match ([regex]::Escape('settings.env.GENTLE_PI_VERIFIER_PREPARER names a file that is not there: ' + [IO.Path]::GetFullPath((Join-Path $moved.GentlePackage 'scripts/prepare-verifier.mjs')) + ' (the next install from polymate fixes it)'))
    $doctor.Text | Should -Match 'settings\.env\.GENTLE_PI_VERIFIER_PROBE_RUNNER names a file that is not there'
  }

  It "says in doctor when Gentle Shell's package lacks a helper of its verifier" {
    $lack = New-PolySandbox (Join-Path $TestDrive 'gentle-flow-lack')
    Remove-Item -LiteralPath (Join-Path $lack.GentlePackage 'scripts/run-probe.mjs')
    $run = Invoke-Poly $lack @('install', '-SkipPlugins')
    $run.Text | Should -Match 'Gentle Shell has no scripts/run-probe\.mjs that Claude Code can use'
    $doctor = Invoke-Poly $lack @('doctor', '-Offline')
    $doctor.Text | Should -Match 'Gentle Shell has no scripts/run-probe\.mjs that Claude Code can use'
  }

  It 'takes those variables out when the workflow is not chosen' {
    $off = New-PolySandbox (Join-Path $TestDrive 'gentle-flow-off')
    (Invoke-Poly $off @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    Write-TestJson (Join-Path $off.Repo 'poly.local.json') ([ordered]@{ components = [ordered]@{ workflow = $false } })
    (Invoke-Poly $off @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    (Read-TestJson (Join-Path $off.Home 'settings.json')).Contains('env') | Should -BeFalse
  }

  It "puts them in a project's settings.local.json, not in its shared settings.json" {
    $proj = New-PolySandbox (Join-Path $TestDrive 'gentle-flow-project')
    $project = Join-Path $TestDrive 'gentle-flow-project/app'
    New-Item -ItemType Directory -Force -Path $project | Out-Null
    $run = Invoke-Poly $proj @('install', '-SkipPlugins', '-Project', $project)
    $run.ExitCode | Should -Be 0 -Because $run.Text
    (Read-TestJson (Join-Path $project '.claude/settings.local.json'))['env']['GENTLE_PI_VERIFIER_PROBE_RUNNER'] | Should -Be ([IO.Path]::GetFullPath((Join-Path $proj.GentlePackage 'scripts/run-probe.mjs')))
    (Read-TestJson (Join-Path $project '.claude/settings.json')).Contains('env') | Should -BeFalse
  }

  It 'names those tools the same way in what each agent says' {
    $explore = Get-Agent 'gentle-ai-explore'
    $explore | Should -Match 'use `Read`, `Grep`, and `Glob`\.'
    $explore | Should -Match 'search and fetch\. Cite the URLs\.'
    $explore | Should -Not -Match 'web_enable'
    Get-Agent 'gentle-ai-verify' | Should -Match 'dedicated `Grep`/`Glob` tools over raw `Bash` grep'
    $worker = Get-Agent 'gentle-ai-worker'
    $worker | Should -Match 'Never delegate or invoke `Agent` tools\.'
    $worker | Should -Match '(?m)^- Use `Glob` for scoped file discovery\.$'
    $worker | Should -Match 'one `Edit` call'
    $worker | Should -Match 'Use `mcp__engram__mem_save` only'
    $worker | Should -Match 'Never run `git add` or any `Agent` tool\.'
  }

  It 'gives them the models of the chosen preset' {
    Get-Agent 'gentle-ai-explore' | Should -Match '(?m)^model: sonnet\neffort: medium$'
    Get-Agent 'gentle-ai-worker' | Should -Match '(?m)^model: opus\neffort: high$'
    Get-Agent 'gentle-ai-verify' | Should -Match '(?m)^model: sonnet\neffort: low$'
  }

  It "removes poly's old agents that Gentle Shell's replace, after a backup" {
    foreach ($pair in @(@('odd-explorer', 'gentle-ai-explore'), @('odd-worker', 'gentle-ai-worker'), @('odd-verify', 'gentle-ai-verify'))) {
      Join-Path $agents "$($pair[0]).md" | Should -Not -Exist
      $install.Text | Should -Match ([regex]::Escape("delete agents/$($pair[0]).md ($($pair[1]) replaces it)"))
      $install.Text | Should -Not -Match "only on this machine: agents/$($pair[0])"
    }
    $backup = Get-ChildItem -LiteralPath (Join-Path $sb.Home '..') -Recurse -Filter 'odd-worker.md' -File -Force | Where-Object { $_.FullName -match 'poly-\d{8}-\d{6}' }
    $backup | Should -Not -BeNullOrEmpty
    Get-Content -Raw $backup[0].FullName | Should -Match 'Old odd-worker\.'
  }

  It 'says in doctor that an install from the app removes an old agent left behind' {
    $left = New-PolySandbox (Join-Path $TestDrive 'gentle-flow-left')
    (Invoke-Poly $left @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    Set-Content -LiteralPath (Join-Path $left.Home 'agents/odd-worker.md') -Value 'Old odd-worker.'
    $doctor = Invoke-Poly $left @('doctor', '-Offline')
    $doctor.Text | Should -Match ([regex]::Escape('agents/odd-worker.md is still here, replaced by gentle-ai-worker (the next install from polymate removes it)'))
  }

  It 'finds nothing to report in doctor' {
    $doctor = Invoke-Poly $sb @('doctor')
    $doctor.Text | Should -Not -Match 'gentle-ai-(explore|verify|worker)[^\n]*(differs|missing|lacks)'
    $doctor.Text | Should -Not -Match 'odd-'
  }

  It 'keeps a model chosen for an old agent as the choice for the agent that replaces it' {
    $own = New-PolySandbox (Join-Path $TestDrive 'gentle-flow-own')
    Write-TestJson (Join-Path $own.Repo 'poly.local.json') ([ordered]@{ modelPreset = 'custom'; models = [ordered]@{ 'odd-worker' = [ordered]@{ model = 'haiku'; effort = '' }; 'jd-fix-agent' = [ordered]@{ model = 'opus'; effort = 'max' } } })
    $run = Invoke-Poly $own @('install', '-SkipPlugins')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $worker = [IO.File]::ReadAllText((Join-Path $own.Home 'agents/gentle-ai-worker.md'))
    $worker | Should -Match '(?m)^model: haiku$'
    $worker | Should -Not -Match '(?m)^effort:'
    $models = ((Invoke-Poly $own @('api', 'state')).Text | ConvertFrom-Json -AsHashtable)['choices']['models']
    $models.Keys | Should -Contain 'gentle-ai-worker'
    $models.Keys | Should -Not -Contain 'odd-worker'
    $models['jd-fix-agent']['effort'] | Should -Be 'max'
  }

  It 'warns when an agent still names a tool Claude Code lacks' {
    $gap = New-PolySandbox (Join-Path $TestDrive 'gentle-flow-gap')
    Add-Content -LiteralPath (Join-Path $gap.GentlePackage 'assets/agents/gentle-ai-verify.md') -Value 'Batch reads with `codemode`.'
    $run = Invoke-Poly $gap @('install', '-SkipPlugins')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'agents/gentle-ai-verify\.md names codemode, a Gentle Shell tool Claude Code lacks'
    (Invoke-Poly $gap @('doctor')).Text | Should -Match 'agents/gentle-ai-verify\.md names codemode, a Gentle Shell tool Claude Code lacks'
  }

  It "keeps poly's old agents where Gentle Shell is not installed" {
    $none = New-PolySandbox (Join-Path $TestDrive 'gentle-flow-none')
    New-Item -ItemType Directory -Force -Path (Join-Path $none.Home 'agents') | Out-Null
    Set-Content -LiteralPath (Join-Path $none.Home 'agents/odd-worker.md') -Value 'Old odd-worker.'
    $run = Invoke-Poly $none @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_PACKAGE = $null }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    Join-Path $none.Home 'agents/odd-worker.md' | Should -Exist
    $run.Text | Should -Not -Match 'only on this machine: agents/odd-worker'
  }
}

Describe 'Gentle Shell: a copied skill keeps what is yours' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'gentle-yours')
    $gentle = Join-Path $TestDrive 'gentle-yours/gentle-home'
    $vars = @{ POLYMATE_GENTLE_DIR = $gentle }
    $skill = Join-Path $sb.Home 'skills/judgment-day'
    $install = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars
  }

  It 'copies empty files too' {
    $install.ExitCode | Should -Be 0 -Because $install.Text
    (Get-Item -LiteralPath (Join-Path $skill 'references/empty.md')).Length | Should -Be 0
    (Get-Item -LiteralPath (Join-Path $skill 'assets/.keep') -Force).Length | Should -Be 0
    (Invoke-Poly $sb @('doctor', '-Offline') -Environment $vars).ExitCode | Should -Be 0
  }

  It 'names a file of yours inside a copied skill without touching it, and ignores .DS_Store' {
    Set-Content -LiteralPath (Join-Path $skill 'mine.md') -Value 'my notes'
    Set-Content -LiteralPath (Join-Path $skill '.DS_Store') -Value 'finder'
    $run = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'only on this machine: skills/judgment-day/mine\.md \(use -Prune to delete it\)'
    $run.Text | Should -Not -Match '\.DS_Store'
    $run.Text | Should -Not -Match ([regex]::Escape($Arrow))
    Join-Path $skill 'mine.md' | Should -Exist
    $doctor = Invoke-Poly $sb @('doctor', '-Offline') -Environment $vars
    $doctor.ExitCode | Should -Be 1
    $doctor.Text | Should -Match 'only on this machine: skills/judgment-day/mine\.md'
    $doctor.Text | Should -Not -Match 'differs: skills/judgment-day|\.DS_Store'
  }

  It 'puts back an edited file of the skill and keeps the files of yours beside it' {
    Add-Content -LiteralPath (Join-Path $skill 'SKILL.md') -Value 'edited by hand'
    $run = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    Get-Content -Raw (Join-Path $skill 'SKILL.md') | Should -Not -Match 'edited by hand'
    Get-Content -Raw (Join-Path $skill 'mine.md') | Should -Match 'my notes'
    Join-Path $skill '.DS_Store' | Should -Exist
  }

  It 'deletes a file of yours only with -Prune, after a backup' {
    $run = Invoke-Poly $sb @('install', '-SkipPlugins', '-Prune') -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'delete skills/judgment-day/mine\.md'
    Join-Path $skill 'mine.md' | Should -Not -Exist
    Join-Path $skill 'SKILL.md' | Should -Exist
    @(Get-ChildItem -Recurse -Force -Filter 'mine.md' (Join-Path $sb.Home 'backups')) | Should -Not -BeNullOrEmpty
    (Invoke-Poly $sb @('doctor', '-Offline') -Environment $vars).ExitCode | Should -Be 0
  }

  It "updates a catalog skill in Gentle Shell's folder too" {
    (Read-TestJson (Join-Path $gentle 'skills/demo/.poly-source.json'))['ref'] | Should -Be $sb.Refs[0]
    $run = Invoke-Poly $sb @('skills', 'demo') -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    (Read-TestJson (Join-Path $sb.Home 'skills/demo/.poly-source.json'))['ref'] | Should -Be $sb.Refs[2]
    (Read-TestJson (Join-Path $gentle 'skills/demo/.poly-source.json'))['ref'] | Should -Be $sb.Refs[2]
  }

  It "keeps the permissions of Gentle Shell's mcp.json" -Skip:$IsWindows {
    $file = Join-Path $gentle 'mcp.json'
    Write-TestJson $file ([ordered]@{ mcpServers = [ordered]@{} })
    [IO.File]::SetUnixFileMode($file, [IO.UnixFileMode] 'UserRead, UserWrite')
    (Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars).ExitCode | Should -Be 0
    (Read-TestJson $file)['mcpServers'].Contains('codegraph') | Should -BeTrue
    [IO.File]::GetUnixFileMode($file) | Should -Be ([IO.UnixFileMode] 'UserRead, UserWrite')
  }
}

Describe 'Gentle Shell: what the repository dropped' {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'gentle-dropped')
    $gentle = Join-Path $TestDrive 'gentle-dropped/gentle-home'
    $mcpFile = Join-Path $gentle 'mcp.json'
    # Servers set up in Gentle Shell by hand: context7 with other arguments than the
    # repository's, and one the repository never lists. Neither is poly's to remove.
    Write-TestJson $mcpFile ([ordered]@{ mcpServers = [ordered]@{ context7 = [ordered]@{ command = 'npx'; args = @('mine') }; mine = [ordered]@{ command = 'mine' } } })
    # A skill folder made by hand.
    New-Item -ItemType Directory -Force -Path (Join-Path $gentle 'skills/own') | Out-Null
    Set-Content -LiteralPath (Join-Path $gentle 'skills/own/SKILL.md') -Value "---`nname: own`n---`nmine"
    $vars = @{ POLYMATE_GENTLE_DIR = $gentle }
    $local = Join-Path $sb.Repo 'poly.local.json'
    $first = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars
  }

  It "records the catalog skills and MCP servers it puts in Gentle Shell's folder, and none set up by hand" {
    $first.ExitCode | Should -Be 0 -Because $first.Text
    $installed = (Read-TestJson $local)['installed']
    @($installed['gentleSkills']) | Should -Contain 'demo'
    @($installed['gentleSkills']) | Should -Not -Contain 'own'
    @($installed['gentleMcp']) | Should -Contain 'codegraph'
    @($installed['gentleMcp']) | Should -Not -Contain 'context7'
    @($installed['gentleMcp']) | Should -Not -Contain 'mine'
  }

  It 'points out what the repository dropped from Gentle Shell, and removes nothing without -Prune' {
    $skills = Join-Path $sb.Repo 'manifest/skills.json'
    $manifest = Read-TestJson $skills
    $manifest['skills'] = @()
    Write-TestJson $skills $manifest
    $repoMcp = Join-Path $sb.Repo 'manifest/mcp.json'
    $mcp = Read-TestJson $repoMcp
    $mcp['mcpServers'].Remove('codegraph')
    $mcp['mcpServers'].Remove('context7')
    Write-TestJson $repoMcp $mcp
    $run = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'no longer in the repository: skill demo in Gentle Shell \(use -Prune to remove it\)'
    $run.Text | Should -Match 'no longer in the repository: mcp codegraph in Gentle Shell \(use -Prune to remove it\)'
    $run.Text | Should -Not -Match '(context7|mine|own) in Gentle Shell'
    Join-Path $gentle 'skills/demo/SKILL.md' | Should -Exist
    (Read-TestJson $mcpFile)['mcpServers'].Contains('codegraph') | Should -BeTrue
  }

  It 'counts them as differences in doctor' {
    $doctor = Invoke-Poly $sb @('doctor', '-Offline') -Environment $vars
    $doctor.ExitCode | Should -Be 1
    $doctor.Text | Should -Match 'no longer in the repository: skill demo in Gentle Shell \(poly install -Prune removes it\)'
    $doctor.Text | Should -Match 'no longer in the repository: mcp codegraph in Gentle Shell'
  }

  It 'removes nothing with -Prune -DryRun' {
    (Invoke-Poly $sb @('install', '-SkipPlugins', '-Prune', '-DryRun') -Environment $vars).ExitCode | Should -Be 0
    Join-Path $gentle 'skills/demo/SKILL.md' | Should -Exist
    (Read-TestJson $mcpFile)['mcpServers'].Contains('codegraph') | Should -BeTrue
  }

  It 'removes them with -Prune, after a backup, and leaves what was set up by hand' {
    $run = Invoke-Poly $sb @('install', '-SkipPlugins', '-Prune') -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'removed skill demo from Gentle Shell'
    $run.Text | Should -Match 'removed mcp codegraph from Gentle Shell'
    Join-Path $gentle 'skills/demo' | Should -Not -Exist
    Join-Path $gentle 'skills/own/SKILL.md' | Should -Exist
    $servers = (Read-TestJson $mcpFile)['mcpServers']
    $servers.Contains('codegraph') | Should -BeFalse
    $servers['context7']['args'] | Should -Be @('mine')
    $servers.Contains('mine') | Should -BeTrue
    $backups = Join-Path $sb.Home 'backups'
    @(Get-ChildItem -Recurse -Force -Filter 'SKILL.md' $backups | Where-Object { $_.FullName -match 'gentle-home' -and $_.FullName -match 'demo' }) | Should -Not -BeNullOrEmpty
    @(Get-ChildItem -Recurse -Force -Filter 'mcp*.json' $backups | Where-Object { (Read-TestJson $_.FullName)['mcpServers'].Contains('codegraph') }) | Should -Not -BeNullOrEmpty
    $installed = (Read-TestJson $local)['installed']
    @($installed['gentleSkills']) | Should -Not -Contain 'demo'
    @($installed['gentleMcp']) | Should -Not -Contain 'codegraph'
    $doctor = Invoke-Poly $sb @('doctor', '-Offline') -Environment $vars
    $doctor.ExitCode | Should -Be 0 -Because $doctor.Text
  }
}

Describe "Gentle AI's installer: its Claude Code edition, with poly's own on top" {
  BeforeAll {
    $sb = New-PolySandbox (Join-Path $TestDrive 'gentle-ai')
    $installer = Join-Path $TestDrive 'gentle-ai/installer/gentle-ai.ps1'
    New-GentleAiInstaller $installer
    $log = Join-Path $TestDrive 'gentle-ai/installer.log'
    $vars = @{ POLYMATE_GENTLE_AI = $installer; POLYMATE_TEST_GENTLE_AI_LOG = $log }
    $install = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars
    $claudeMd = Get-Content -Raw (Join-Path $sb.Home 'CLAUDE.md')
    $settings = Read-TestJson (Join-Path $sb.Home 'settings.json')
    $doctor = Invoke-Poly $sb @('doctor') -Environment $vars
    # The copy of the installer install keeps in the profile, for the hooks to call.
    $copy = [IO.Path]::GetFullPath((Join-Path $sb.Home 'poly/bin/gentle-ai.ps1'))
  }

  It 'installs without errors' {
    $install.ExitCode | Should -Be 0 -Because $install.Text
  }

  It "runs the installer for Claude Code's persona and skills in a staging folder, with no telemetry and no self-update" {
    $lines = Get-Content -LiteralPath $log
    $lines | Should -Contain 'args=install --agent claude-code --components persona,skills --persona gentleman'
    $lines | Should -Contain 'DO_NOT_TRACK=1'
    $lines | Should -Contain 'GENTLE_AI_NO_SELF_UPDATE=1'
    # The install's run (doctor runs it again, into a folder of its own).
    $first = { param($Name) $lines | Where-Object { $_.StartsWith("$Name=") } | Select-Object -First 1 }
    $stageHome = (& $first 'HOME') -replace '^HOME=', ''
    $stageHome | Should -Not -BeNullOrEmpty
    & $first 'USERPROFILE' | Should -Be "USERPROFILE=$stageHome"
    & $first 'CLAUDE_CONFIG_DIR' | Should -Be "CLAUDE_CONFIG_DIR=$(Join-Path $stageHome '.claude')"
    $stageHome | Should -Not -Be (Split-Path -Parent $sb.Home)
    Split-Path -Leaf $stageHome | Should -Match '^poly-gentle-ai-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' -Because 'each run gets a folder no one can guess'
    Test-Path -LiteralPath $stageHome | Should -BeFalse -Because 'the staging folder is removed when poly ends'
  }

  It "calls a copy of the gentle-ai it ran, kept in the profile, in the hooks it takes" {
    $gentle = @($settings['hooks'].Values | ForEach-Object { $_ } | ForEach-Object { $_['hooks'] } | ForEach-Object { [string] $_['command'] } | Where-Object { $_ -match 'gentle-ai' })
    $gentle.Count | Should -BeGreaterThan 0
    foreach ($command in $gentle) { $command.StartsWith("`"$copy`" ") | Should -BeTrue -Because $command }
    $copy | Should -Exist
    (Get-FileHash -LiteralPath $copy -Algorithm SHA256).Hash | Should -Be (Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash
  }

  It 'does not write the copy again when install runs with the same installer' {
    $old = [datetime]::new(2001, 1, 1, 0, 0, 0, [DateTimeKind]::Utc)
    [IO.File]::SetLastWriteTimeUtc($copy, $old)
    $again = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars
    $again.ExitCode | Should -Be 0 -Because $again.Text
    [IO.File]::GetLastWriteTimeUtc($copy) | Should -Be $old
    $again.Text | Should -Not -Match 'poly[\\/]bin[\\/]gentle-ai'
  }

  It 'says what it would copy on -DryRun, and copies nothing' {
    $dry = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-dry')
    $run = Invoke-Poly $dry @('install', '-SkipPlugins', '-DryRun') -Environment @{ POLYMATE_GENTLE_AI = $installer }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'copy \S*gentle-ai\.ps1 to \S*poly[\\/]bin[\\/]gentle-ai\.ps1'
    Join-Path $dry.Home 'poly/bin/gentle-ai.ps1' | Should -Not -Exist
  }

  It "calls the installer itself in the hooks when its first copy cannot be written" {
    $blocked = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-blocked-copy')
    # A file where the copy's folder goes: the copy cannot be written.
    New-Item -ItemType Directory -Path (Join-Path $blocked.Home 'poly') -Force | Out-Null
    Set-Content -LiteralPath (Join-Path $blocked.Home 'poly/bin') -Value 'not a folder'
    $run = Invoke-Poly $blocked @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match "could not copy .*: Gentle AI's hooks run \S*gentle-ai\.ps1 until a copy can be written"
    $run.Text | Should -Not -Match 'keep the copy that is there'
    $hooks = (Read-TestJson (Join-Path $blocked.Home 'settings.json'))['hooks']
    $gentle = @($hooks.Values | ForEach-Object { $_ } | ForEach-Object { $_['hooks'] } | ForEach-Object { [string] $_['command'] } | Where-Object { $_ -match 'gentle-ai' })
    $gentle.Count | Should -BeGreaterThan 0
    $quoted = '"' + [IO.Path]::GetFullPath($installer) + '" '
    foreach ($command in $gentle) { $command.StartsWith($quoted) | Should -BeTrue -Because $command }
  }

  It "names its copy plain gentle-ai when the installer's extension is not only letters and digits" {
    $odd = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-odd-ext')
    # A release name whose last dot is not an extension Windows runs a program by.
    $named = Join-Path $TestDrive 'gentle-ai-odd-ext/installer/gentle-ai_1.2.3_linux_amd64'
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $named) | Out-Null
    if ($IsWindows) {
      # Windows runs a program under any name; .NET Framework's compiler makes one that runs the fake installer.
      $csc = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
      if (-not (Test-Path -LiteralPath $csc -PathType Leaf)) { Set-ItResult -Skipped -Because 'no C# compiler to build a program with that name'; return }
      $source = Join-Path $TestDrive 'gentle-ai-odd-ext/stub.cs'
      $exe = Join-Path $TestDrive 'gentle-ai-odd-ext/stub.exe'
      # pwsh by name: a Store install's own path cannot be run from another program.
      Set-Content -LiteralPath $source -Value ('class P { static int Main(string[] a) { var i = new System.Diagnostics.ProcessStartInfo("pwsh", "-NoProfile -NonInteractive -File \"' + $installer.Replace('\', '\\') + '\" " + string.Join(" ", a)); i.UseShellExecute = false; var p = System.Diagnostics.Process.Start(i); p.WaitForExit(); return p.ExitCode; } }')
      & $csc /nologo "/out:$exe" $source | Out-Null
      Move-Item -LiteralPath $exe -Destination $named
    } else {
      Set-Content -LiteralPath $named -Value "#!/bin/sh`nexec pwsh -NoProfile -NonInteractive -File '$installer' `"`$@`""
      [IO.File]::SetUnixFileMode($named, [IO.UnixFileMode] 'UserRead, UserWrite, UserExecute')
    }
    $run = Invoke-Poly $odd @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $named }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $oddCopy = [IO.Path]::GetFullPath((Join-Path $odd.Home 'poly/bin/gentle-ai'))
    @(Get-ChildItem -LiteralPath (Join-Path $odd.Home 'poly/bin') -Force | ForEach-Object Name) | Should -Be @('gentle-ai')
    $hooks = (Read-TestJson (Join-Path $odd.Home 'settings.json'))['hooks']
    $gentle = @($hooks.Values | ForEach-Object { $_ } | ForEach-Object { $_['hooks'] } | ForEach-Object { [string] $_['command'] } | Where-Object { $_ -match 'gentle-ai' })
    $gentle.Count | Should -BeGreaterThan 0
    foreach ($command in $gentle) { $command.StartsWith("`"$oddCopy`" ") | Should -BeTrue -Because $command }
    $export = Invoke-Poly $odd @('export') -Environment @{ POLYMATE_GENTLE_AI = $named }
    $export.ExitCode | Should -Be 0 -Because $export.Text
    $text = Get-Content -Raw (Join-Path $odd.Repo 'manifest/settings.json')
    $text | Should -Not -Match 'poly[\\/]+bin'
    $text.Contains((Split-Path -Parent $odd.Home).Replace('\', '\\')) | Should -BeFalse
  }

  It "keeps the installer's path out of the repository's settings when the hooks call it, whatever its name" {
    $renamedBox = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-renamed')
    $renamed = Join-Path $TestDrive 'gentle-ai-renamed/installer/Gentle-AI-dev.ps1'
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $renamed) | Out-Null
    Copy-Item -LiteralPath $installer -Destination $renamed
    # A file where the copy's folder goes: the hooks call the installer itself.
    New-Item -ItemType Directory -Path (Join-Path $renamedBox.Home 'poly') -Force | Out-Null
    Set-Content -LiteralPath (Join-Path $renamedBox.Home 'poly/bin') -Value 'not a folder'
    $renamedVars = @{ POLYMATE_GENTLE_AI = $renamed }
    $run = Invoke-Poly $renamedBox @('install', '-SkipPlugins') -Environment $renamedVars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $hooks = (Read-TestJson (Join-Path $renamedBox.Home 'settings.json'))['hooks']
    $commands = @($hooks.Values | ForEach-Object { $_ } | ForEach-Object { $_['hooks'] } | ForEach-Object { [string] $_['command'] })
    @($commands | Where-Object { $_.StartsWith('"' + [IO.Path]::GetFullPath($renamed) + '" ') }).Count | Should -BeGreaterThan 0
    $export = Invoke-Poly $renamedBox @('export') -Environment $renamedVars
    $export.ExitCode | Should -Be 0 -Because $export.Text
    $text = Get-Content -Raw (Join-Path $renamedBox.Repo 'manifest/settings.json')
    $text | Should -Not -Match 'Gentle-AI-dev'
    $text.Contains((Split-Path -Parent $renamedBox.Home).Replace('\', '\\')) | Should -BeFalse
    $text.Contains($TestDrive.Replace('\', '\\')) | Should -BeFalse
    $doctor = Invoke-Poly $renamedBox @('doctor', '-Offline') -Environment $renamedVars
    $doctor.Text | Should -Not -Match 'Gentle-AI-dev\.ps1, which is not there'
  }

  It "keeps a renamed installer the hooks call out of export and names it on doctor once it is gone, without POLYMATE_GENTLE_AI" {
    $gaiBox = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-gai')
    $gai = Join-Path $TestDrive 'gentle-ai-gai/installer/gai.ps1'
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $gai) | Out-Null
    Copy-Item -LiteralPath $installer -Destination $gai
    # A file where the copy's folder goes: the hooks call the installer itself.
    New-Item -ItemType Directory -Path (Join-Path $gaiBox.Home 'poly') -Force | Out-Null
    Set-Content -LiteralPath (Join-Path $gaiBox.Home 'poly/bin') -Value 'not a folder'
    $run = Invoke-Poly $gaiBox @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $gai }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $hooks = (Read-TestJson (Join-Path $gaiBox.Home 'settings.json'))['hooks']
    $commands = @($hooks.Values | ForEach-Object { $_ } | ForEach-Object { $_['hooks'] } | ForEach-Object { [string] $_['command'] })
    @($commands | Where-Object { $_.StartsWith('"' + [IO.Path]::GetFullPath($gai) + '" ') }).Count | Should -BeGreaterThan 0
    # The app never sets POLYMATE_GENTLE_AI: export and doctor run without it.
    $export = Invoke-Poly $gaiBox @('export')
    $export.ExitCode | Should -Be 0 -Because $export.Text
    $text = Get-Content -Raw (Join-Path $gaiBox.Repo 'manifest/settings.json')
    $text | Should -Not -Match 'gai\.ps1'
    $text | Should -Not -Match 'gentleAiPrograms'
    $text.Contains((Split-Path -Parent $gaiBox.Home).Replace('\', '\\')) | Should -BeFalse
    $text.Contains($TestDrive.Replace('\', '\\')) | Should -BeFalse
    Remove-Item -LiteralPath $gai -Force
    $doctor = Invoke-Poly $gaiBox @('doctor', '-Offline')
    $doctor.Text | Should -Match "Gentle AI's hooks run \S*gai\.ps1, which is not there"
  }

  It "calls the copy in the hooks once a later install in the same run writes it" {
    $later = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-later-copy')
    $blocker = Join-Path $later.Home 'poly/bin'
    New-Item -ItemType Directory -Path (Join-Path $later.Home 'poly') -Force | Out-Null
    Set-Content -LiteralPath $blocker -Value 'not a folder'
    # The first install's MCP step clears the way, so the second install in the same run can write the copy.
    $shim = Join-Path $later.Shim 'claude.ps1'
    Set-Content -LiteralPath $shim -Value ("if (`$args[0] -eq 'mcp' -and (Test-Path -LiteralPath '$blocker' -PathType Leaf)) { Remove-Item -LiteralPath '$blocker' -Force }`n" + (Get-Content -Raw -LiteralPath $shim))
    $laterLog = Join-Path $TestDrive 'gentle-ai-later-copy/installer.log'
    # Setup and install, back to the menu, setup with the same choices and install, quit.
    $keys = Join-Keys @('Enter', 2, 'Enter', 'Enter', 9, 'Enter', 'Enter', 7, 'Escape')
    $run = Invoke-Poly $later -Environment @{ POLYMATE_GENTLE_AI = $installer; POLYMATE_TEST_GENTLE_AI_LOG = $laterLog; POLYMATE_KEYS = $keys; POLYMATE_LINES = '40'; POLYMATE_COLUMNS = '100' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    @(Get-Content -LiteralPath $laterLog | Where-Object { $_.StartsWith('args=') }) | Should -HaveCount 1 -Because 'both installs use the same run'
    $laterCopy = [IO.Path]::GetFullPath((Join-Path $later.Home 'poly/bin/gentle-ai.ps1'))
    $laterCopy | Should -Exist
    $hooks = (Read-TestJson (Join-Path $later.Home 'settings.json'))['hooks']
    $gentle = @($hooks.Values | ForEach-Object { $_ } | ForEach-Object { $_['hooks'] } | ForEach-Object { [string] $_['command'] } | Where-Object { $_ -match 'gentle-ai' })
    $gentle.Count | Should -BeGreaterThan 0
    foreach ($command in $gentle) { $command.StartsWith("`"$laterCopy`" ") | Should -BeTrue -Because $command }
  }

  It "finds no hooks drift on doctor while its first copy cannot be written, and says why the hooks run the installer" {
    $still = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-still-blocked')
    New-Item -ItemType Directory -Path (Join-Path $still.Home 'poly') -Force | Out-Null
    Set-Content -LiteralPath (Join-Path $still.Home 'poly/bin') -Value 'not a folder'
    (Invoke-Poly $still @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer }).ExitCode | Should -Be 0
    $check = Invoke-Poly $still @('doctor', '-Offline') -Environment @{ POLYMATE_GENTLE_AI = $installer }
    $check.Text | Should -Not -Match 'settings\.hooks differs'
    @([regex]::Matches($check.Text, "Gentle AI's hooks run its installer \S*gentle-ai\.ps1 because its copy \S*poly[\\/]bin[\\/]gentle-ai\.ps1 is not there \(the next install writes it\)")) | Should -HaveCount 1
  }

  It "keeps a .cmd installer's extension in its copy" -Skip:(-not $IsWindows) {
    $cmdbox = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-cmd')
    $wrapper = Join-Path $TestDrive 'gentle-ai-cmd/installer/gentle-ai.cmd'
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $wrapper) | Out-Null
    # pwsh by name: a Store install's own path cannot be run from cmd.
    Set-Content -LiteralPath $wrapper -Value "@pwsh -NoProfile -NonInteractive -File `"$installer`" %*"
    $run = Invoke-Poly $cmdbox @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $wrapper }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $cmdCopy = [IO.Path]::GetFullPath((Join-Path $cmdbox.Home 'poly/bin/gentle-ai.cmd'))
    $cmdCopy | Should -Exist
    Join-Path $cmdbox.Home 'poly/bin/gentle-ai' | Should -Not -Exist
    $hooks = (Read-TestJson (Join-Path $cmdbox.Home 'settings.json'))['hooks']
    $gentle = @($hooks.Values | ForEach-Object { $_ } | ForEach-Object { $_['hooks'] } | ForEach-Object { [string] $_['command'] } | Where-Object { $_ -match 'gentle-ai' })
    $gentle.Count | Should -BeGreaterThan 0
    foreach ($command in $gentle) { $command.StartsWith("`"$cmdCopy`" ") | Should -BeTrue -Because $command }
    $doctor = Invoke-Poly $cmdbox @('doctor') -Environment @{ POLYMATE_GENTLE_AI = $wrapper }
    $doctor.Text | Should -Not -Match 'gentle-ai\.cmd.*(missing|not there|not found)'
  }

  It 'replaces the copy whole when the installer changes, and leaves no temporary file' {
    $swap = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-swap')
    (Invoke-Poly $swap @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer }).ExitCode | Should -Be 0
    $newer = Join-Path $TestDrive 'gentle-ai-swap/newer/gentle-ai.ps1'
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $newer) | Out-Null
    Set-Content -LiteralPath $newer -Value ((Get-Content -Raw -LiteralPath $installer) + "`n# a newer build`n")
    $run = Invoke-Poly $swap @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $newer }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $swapCopy = Join-Path $swap.Home 'poly/bin/gentle-ai.ps1'
    (Get-FileHash -LiteralPath $swapCopy -Algorithm SHA256).Hash | Should -Be (Get-FileHash -LiteralPath $newer -Algorithm SHA256).Hash
    @(Get-ChildItem -LiteralPath (Join-Path $swap.Home 'poly/bin') -Force | ForEach-Object Name) | Should -Be @('gentle-ai.ps1')
  }

  It 'keeps the old copy whole and leaves no temporary file when the copy is in use' -Skip:(-not $IsWindows) {
    $busy = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-busy')
    (Invoke-Poly $busy @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer }).ExitCode | Should -Be 0
    $busyCopy = Join-Path $busy.Home 'poly/bin/gentle-ai.ps1'
    $before = (Get-FileHash -LiteralPath $busyCopy -Algorithm SHA256).Hash
    $newer = Join-Path $TestDrive 'gentle-ai-busy/newer/gentle-ai.ps1'
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $newer) | Out-Null
    Set-Content -LiteralPath $newer -Value ((Get-Content -Raw -LiteralPath $installer) + "`n# a newer build`n")
    # Held open as Windows holds a running program: readable, not replaceable.
    $held = [IO.File]::Open($busyCopy, 'Open', 'Read', 'Read')
    try { $run = Invoke-Poly $busy @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $newer } }
    finally { $held.Dispose() }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match "keep the copy that is there"
    (Get-FileHash -LiteralPath $busyCopy -Algorithm SHA256).Hash | Should -Be $before
    @(Get-ChildItem -LiteralPath (Join-Path $busy.Home 'poly/bin') -Force | ForEach-Object Name) | Should -Be @('gentle-ai.ps1')
  }

  It "keeps the user's own hooks that call gentle-ai by name on export" {
    $own = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-export-own')
    (Invoke-Poly $own @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer }).ExitCode | Should -Be 0
    $path = Join-Path $own.Home 'settings.json'
    $settings = Read-TestJson $path
    $settings['hooks']['SessionEnd'] = @([ordered]@{ hooks = @([ordered]@{ type = 'command'; command = 'gentle-ai sdd-status --quiet' }) })
    Write-TestJson $path $settings
    $export = Invoke-Poly $own @('export')
    $export.ExitCode | Should -Be 0 -Because $export.Text
    $text = Get-Content -Raw (Join-Path $own.Repo 'manifest/settings.json')
    $text | Should -Match 'gentle-ai sdd-status --quiet'
    $text | Should -Not -Match 'poly[\\/]+bin'
    $text.Contains((Split-Path -Parent $own.Home).Replace('\', '\\')) | Should -BeFalse
  }

  It 'replaces a read-only copy when the installer changes' -Skip:(-not $IsWindows) {
    $ro = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-read-only')
    (Invoke-Poly $ro @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer }).ExitCode | Should -Be 0
    $roCopy = Join-Path $ro.Home 'poly/bin/gentle-ai.ps1'
    Set-ItemProperty -LiteralPath $roCopy -Name IsReadOnly -Value $true
    $newer = Join-Path $TestDrive 'gentle-ai-read-only/newer/gentle-ai.ps1'
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $newer) | Out-Null
    Set-Content -LiteralPath $newer -Value ((Get-Content -Raw -LiteralPath $installer) + "`n# a newer build`n")
    Set-ItemProperty -LiteralPath $newer -Name IsReadOnly -Value $true
    $run = Invoke-Poly $ro @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $newer }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Not -Match 'could not copy'
    (Get-FileHash -LiteralPath $roCopy -Algorithm SHA256).Hash | Should -Be (Get-FileHash -LiteralPath $newer -Algorithm SHA256).Hash
    (Get-Item -LiteralPath $roCopy).IsReadOnly | Should -BeFalse -Because 'the next update must be able to replace it'
  }

  It "drops a repository hook that calls gentle-ai by name for what Gentle AI's own hook already runs" {
    $dup = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-duplicate-hook')
    $manifest = Join-Path $dup.Repo 'manifest/settings.json'
    $repo = Read-TestJson $manifest
    if (-not $repo.Contains('hooks')) { $repo['hooks'] = [ordered]@{} }
    $repo['hooks']['Stop'] = @(@($repo['hooks']['Stop'] | Where-Object { $null -ne $_ }) + [ordered]@{ matcher = ''; hooks = @([ordered]@{ type = 'command'; command = 'gentle-ai review stop-hook --agent claude-code'; timeout = 60 }) })
    $repo['hooks']['SessionEnd'] = @([ordered]@{ hooks = @([ordered]@{ type = 'command'; command = 'gentle-ai sdd-status --quiet' }) })
    Write-TestJson $manifest $repo
    $run = Invoke-Poly $dup @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $hooks = (Read-TestJson (Join-Path $dup.Home 'settings.json'))['hooks']
    $stop = @($hooks['Stop'] | ForEach-Object { $_['hooks'] } | ForEach-Object { [string] $_['command'] } | Where-Object { $_ -match 'review stop-hook' })
    $stop.Count | Should -Be 1 -Because ($stop -join ' | ')
    $stop[0].StartsWith('"') | Should -BeTrue -Because "Gentle AI's own hook, by its path, is the one kept"
    @($hooks['SessionEnd'] | ForEach-Object { $_['hooks'] } | ForEach-Object { [string] $_['command'] }) | Should -Contain 'gentle-ai sdd-status --quiet'
  }

  It "names only the missing copy on doctor when the copy install wrote is gone" {
    $gone = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-copy-gone')
    (Invoke-Poly $gone @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer }).ExitCode | Should -Be 0
    $goneCopy = Join-Path $gone.Home 'poly/bin/gentle-ai.ps1'
    Remove-Item -LiteralPath $goneCopy
    $doctor = Invoke-Poly $gone @('doctor') -Environment @{ POLYMATE_GENTLE_AI = $installer }
    $doctor.Text | Should -Match "Gentle AI's hooks run \S*gentle-ai\.ps1, which is not there"
    $doctor.Text | Should -Not -Match 'hooks differs'
    $doctor.Text | Should -Not -Match 'hooks run its installer'
  }

  It "keeps Gentle AI's hooks and this machine's paths out of the repository's settings on export" {
    $ex = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-export-hooks')
    (Invoke-Poly $ex @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer }).ExitCode | Should -Be 0
    $local = Join-Path $ex.Home 'poly.local.json'
    if (Test-Path -LiteralPath $local) { (Read-TestJson $local).Contains('mcp') | Should -BeFalse }
    $export = Invoke-Poly $ex @('export')
    $export.ExitCode | Should -Be 0 -Because $export.Text
    $text = Get-Content -Raw (Join-Path $ex.Repo 'manifest/settings.json')
    $text | Should -Not -Match 'gentle-ai'
    $text | Should -Not -Match 'poly[\\/]+bin'
    $homeDir = Split-Path -Parent $ex.Home
    $text.Contains($homeDir) | Should -BeFalse
    $text.Contains($homeDir.Replace('\', '\\')) | Should -BeFalse
    $text.Contains($homeDir.Replace('\', '/')) | Should -BeFalse
    $hooks = (Read-TestJson (Join-Path $ex.Repo 'manifest/settings.json'))['hooks']
    $commands = @($hooks.Values | ForEach-Object { $_ } | ForEach-Object { $_['hooks'] } | ForEach-Object { [string] $_['command'] })
    @($commands | Where-Object { $_ -match 'codegraph' }).Count | Should -BeGreaterThan 0 -Because "poly's own hooks stay"
  }

  It "turns off Gentle AI's telemetry and self-update in the profile's env" {
    $settings['env']['DO_NOT_TRACK'] | Should -Be '1'
    $settings['env']['GENTLE_AI_NO_SELF_UPDATE'] | Should -Be '1'
  }

  It "runs the installer again with the persona chosen in the menu's second setup" {
    $menu = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-menu')
    $menuLog = Join-Path $TestDrive 'gentle-ai-menu/installer.log'
    # Setup with the Neutral persona and install, back to the menu, setup with Gentleman and install, quit.
    $keys = Join-Keys @('Enter', 2, 'Down', 'Enter', 'Enter', 9, 'Up', 'Enter', 'Enter', 7, 'Escape')
    $run = Invoke-Poly $menu -Environment @{ POLYMATE_GENTLE_AI = $installer; POLYMATE_TEST_GENTLE_AI_LOG = $menuLog; POLYMATE_KEYS = $keys; POLYMATE_LINES = '40'; POLYMATE_COLUMNS = '100' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $runs = @(Get-Content -LiteralPath $menuLog | Where-Object { $_.StartsWith('args=') })
    $runs | Should -Contain 'args=install --agent claude-code --components persona,skills --persona neutral'
    $runs[-1] | Should -Be 'args=install --agent claude-code --components persona,skills --persona gentleman'
    Get-Content -Raw (Join-Path $menu.Home 'CLAUDE.md') | Should -Match "Gentle AI's gentleman rules\."
  }

  It "keeps Gentle AI's rules out of the repository on export, so the next install has them once" {
    $ex = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-export')
    $exVars = @{ POLYMATE_GENTLE_AI = $installer }
    (Invoke-Poly $ex @('install', '-SkipPlugins') -Environment $exVars).ExitCode | Should -Be 0
    $export = Invoke-Poly $ex @('export')
    $export.ExitCode | Should -Be 0 -Because $export.Text
    $repoMd = Get-Content -Raw (Join-Path $ex.Repo 'claude/CLAUDE.md')
    $repoMd | Should -Not -Match 'gentle-ai:'
    $repoMd | Should -CMatch '^# Polymate'
    $again = Invoke-Poly $ex @('install', '-SkipPlugins') -Environment $exVars
    $again.ExitCode | Should -Be 0 -Because $again.Text
    ([regex]::Matches((Get-Content -Raw (Join-Path $ex.Home 'CLAUDE.md')), '<!-- gentle-ai:persona -->')).Count | Should -Be 1
  }

  It "keeps Gentle AI's unmarked text above poly's heading out of the repository on export" {
    $ex = New-PolySandbox (Join-Path $TestDrive 'gentle-ai-export-unmarked')
    $exVars = @{ POLYMATE_GENTLE_AI = $installer; POLYMATE_TEST_GENTLE_AI_UNMARKED = '1' }
    (Invoke-Poly $ex @('install', '-SkipPlugins') -Environment $exVars).ExitCode | Should -Be 0
    $homeMd = Join-Path $ex.Home 'CLAUDE.md'
    $text = [IO.File]::ReadAllText($homeMd)
    $text | Should -Match "Gentle AI's unmarked preface\."
    # A rule added to poly's own part, so export takes the section back.
    [IO.File]::WriteAllText($homeMd, $text.Replace('<!-- poly:end -->', "A rule of mine for the repository.`n<!-- poly:end -->"))
    $export = Invoke-Poly $ex @('export') -Environment $exVars
    $export.ExitCode | Should -Be 0 -Because $export.Text
    $repoMd = Get-Content -Raw (Join-Path $ex.Repo 'claude/CLAUDE.md')
    $repoMd | Should -Match 'A rule of mine for the repository\.'
    $repoMd | Should -Not -Match 'unmarked preface|gentle-ai:|# Gentle AI'
    $repoMd | Should -CMatch '^# Polymate'
  }

  It "puts Gentle AI's rules in poly's section of CLAUDE.md, then poly's own" {
    $claudeMd | Should -Match "(?s)<!-- poly:start -->.*<!-- gentle-ai:persona -->.*Gentle AI's gentleman rules\..*Run gentle-ai review assess\..*# polymate.*## CodeGraph.*<!-- poly:end -->"
    $claudeMd | Should -Not -Match "`r"
    $claudeMd | Should -Not -Match '## Organic Driven Development'
  }

  It "takes the installer's skills, shared files and agents as it wrote them" {
    Get-Content -Raw (Join-Path $sb.Home 'skills/judgment-day/SKILL.md') | Should -Match "Gentle AI's Claude Code judgment-day\."
    Get-Content -Raw (Join-Path $sb.Home 'skills/go-testing/SKILL.md') | Should -Match "Gentle AI's go-testing\."
    Get-Content -Raw (Join-Path $sb.Home 'skills/_shared/skill-resolver.md') | Should -Match "Gentle AI's skill resolver\."
    foreach ($lens in 'review-risk', 'review-resilience', 'review-readability', 'review-reliability', 'review-refuter') {
      Get-Content -Raw (Join-Path $sb.Home "agents/$lens.md") | Should -Match "Gentle AI's $lens\."
    }
    $install.Text | Should -Not -Match ([regex]::Escape([string] [char] 0x26A0)) -Because 'nothing is missing'
    $judge = Get-Content -Raw (Join-Path $sb.Home 'agents/jd-judge-a.md')
    $judge | Should -Match "Gentle AI's judge A for Claude Code\."
    $judge | Should -Match '(?m)^tools: Read, Glob, Grep$'
    $judge | Should -Match '(?m)^model: opus$' -Because "this machine's model choice still applies"
    $lens = Get-Content -Raw (Join-Path $sb.Home 'agents/review-risk.md')
    $lens | Should -Match '(?m)^model: sonnet$'
    $lens | Should -Match '(?m)^effort: medium$' -Because "the preset chooses the review lenses' model too"
    Get-Content -Raw (Join-Path $sb.Home 'agents/review-refuter.md') | Should -Match '(?m)^model: opus$'
  }

  It 'keeps taking from the package what the installer does not write' {
    Get-Content -Raw (Join-Path $sb.Home 'skills/design/SKILL.md') | Should -Match 'mcp__polymate__design'
    Get-Content -Raw (Join-Path $sb.Home 'agents/gentle-ai-explore.md') | Should -Match '(?m)^name: gentle-ai-explore$'
  }

  It "keeps poly's output style and settings, and adds the installer's hooks but the telemetry ones" {
    Get-Content -Raw (Join-Path $sb.Home 'output-styles/gentleman.md') | Should -Not -Match "Gentle AI's output style"
    $commands = @($settings['hooks'].Values | ForEach-Object { $_ } | ForEach-Object { $_['hooks'] } | ForEach-Object { $_['command'] })
    $commands | Should -Contain "`"$copy`" review stop-hook --agent claude-code"
    $prompt = @($settings['hooks']['UserPromptSubmit'] | ForEach-Object { $_['hooks'] } | ForEach-Object { $_['command'] })
    $prompt | Should -Contain "`"$copy`" skill-registry refresh --quiet"
    @($prompt | Where-Object { $_ -match 'codegraph' }).Count | Should -BeGreaterThan 0 -Because "poly's own prompt hook comes first and stays"
    @($commands | Where-Object { $_ -match 'telemetry' }) | Should -HaveCount 0
    $settings['hooks'].Contains('SubagentStop') | Should -BeFalse
    @($settings['hooks']['Stop']) | Should -HaveCount 1
    @($commands | Where-Object { $_ -match 'codegraph' }).Count | Should -BeGreaterThan 0 -Because "poly's own hooks stay"
  }

  It "keeps this machine's permission mode and output style over the installer's" {
    $repo = Read-TestJson (Join-Path $sb.Repo 'manifest/settings.json')
    "$($settings['permissions']['defaultMode'])" | Should -Be "$($repo['permissions']['defaultMode'])"
    $settings['outputStyle'] | Should -Be 'Gentleman'
  }

  It 'adds nothing twice when install runs again' {
    $again = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars
    $again.ExitCode | Should -Be 0 -Because $again.Text
    $twice = Read-TestJson (Join-Path $sb.Home 'settings.json')
    @($twice['hooks']['Stop']) | Should -HaveCount 1
    @($twice['hooks']['SessionStart']) | Should -HaveCount 1
    ([regex]::Matches((Get-Content -Raw (Join-Path $sb.Home 'CLAUDE.md')), '<!-- gentle-ai:persona -->')).Count | Should -Be 1
  }

  It 'runs no installer for a project, and gives it neither its rules nor /rdd' {
    $project = Join-Path $TestDrive 'gentle-ai/project'
    New-Item -ItemType Directory -Force -Path $project | Out-Null
    $projectLog = Join-Path $TestDrive 'gentle-ai/project.log'
    $run = Invoke-Poly $sb @('install', '-SkipPlugins', '-Project', $project) -Environment @{ POLYMATE_GENTLE_AI = $installer; POLYMATE_TEST_GENTLE_AI_LOG = $projectLog }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    Test-Path -LiteralPath $projectLog | Should -BeFalse
    $run.Text | Should -Not -Match "Gentle AI's installer"
    Join-Path $project '.claude/commands/rdd.md' | Should -Not -Exist
    Get-Content -Raw (Join-Path $project '.claude/CLAUDE.md') | Should -Not -Match 'gentle-ai:persona'
  }

  It 'installs the /rdd command' {
    Get-Content -Raw (Join-Path $sb.Home 'commands/rdd.md') | Should -Match 'gentle-ai review mode \$ARGUMENTS'
  }

  It 'finds nothing to change on doctor right after' {
    $doctor.ExitCode | Should -Be 0 -Because $doctor.Text
  }

  # Last: it deletes the copy.
  It "says on doctor that a Gentle AI hook's program is gone when its copy is deleted" {
    Remove-Item -LiteralPath $copy -Force
    $gone = Invoke-Poly $sb @('doctor', '-Offline') -Environment $vars
    $gone.ExitCode | Should -Be 1 -Because $gone.Text
    @([regex]::Matches($gone.Text, "Gentle AI's hooks run \S*poly[\\/]bin[\\/]gentle-ai\.ps1, which is not there")) | Should -HaveCount 1
  }
}

Describe "Gentle AI's installer missing or failing" {
  It "installs poly's rules alone and says why, when the package has no installer" {
    $sb = New-PolySandbox (Join-Path $TestDrive 'no-installer')
    $run = Invoke-Poly $sb @('install', '-SkipPlugins')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match "Gentle AI's installer \(gentle-ai\) was not found"
    $text = Get-Content -Raw (Join-Path $sb.Home 'CLAUDE.md')
    $text | Should -Match '(?s)<!-- poly:start -->.*# polymate.*<!-- poly:end -->'
    $text | Should -Not -Match 'gentle-ai:persona'
    $text | Should -Match '(?s)# polymate.*## Safety.*Never commit unless the user asks.*### Remote operations.*<!-- poly:end -->' -Because "poly's safety rules do not depend on the installer"
    $text | Should -Match 'AI attribution'
    $env = (Read-TestJson (Join-Path $sb.Home 'settings.json'))['env']
    $env.Contains('DO_NOT_TRACK') | Should -BeFalse -Because 'without the installer there is nothing of it to turn off'
    $env.Contains('GENTLE_AI_NO_SELF_UPDATE') | Should -BeFalse
    Join-Path $sb.Home 'skills/go-testing' | Should -Not -Exist
    $run.Text | Should -Not -Match 'Gentle Shell has no skills/go-testing'
    Get-Content -Raw (Join-Path $sb.Home 'skills/judgment-day/SKILL.md') | Should -Match "Gentle Shell's judgment-day\." -Because 'the package still gives its own'
  }

  It "says the installer failed, with its last line, and keeps going without it" {
    $sb = New-PolySandbox (Join-Path $TestDrive 'failing-installer')
    $installer = Join-Path $TestDrive 'failing-installer/installer/gentle-ai.ps1'
    New-GentleAiInstaller $installer
    $run = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer; POLYMATE_TEST_GENTLE_AI_FAIL = '1' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match "Gentle AI's installer .*gentle-ai\.ps1 failed \(exit 3: install failed: boom\)"
    Get-Content -Raw (Join-Path $sb.Home 'CLAUDE.md') | Should -Not -Match 'gentle-ai:persona'
    $doctor = Invoke-Poly $sb @('doctor', '-Offline') -Environment @{ POLYMATE_GENTLE_AI = $installer; POLYMATE_TEST_GENTLE_AI_FAIL = '1' }
    $doctor.Text | Should -Match "Gentle AI's installer .*gentle-ai\.ps1 failed \(exit 3: install failed: boom\)"
  }

  It 'says the installer failed when there is no Gentle Shell package too' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'failing-no-package')
    $installer = Join-Path $TestDrive 'failing-no-package/installer/gentle-ai.ps1'
    New-GentleAiInstaller $installer
    # A first install with everything there, so nothing from the package is missing afterwards.
    (Invoke-Poly $sb @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer }).ExitCode | Should -Be 0
    $vars = @{ POLYMATE_GENTLE_PACKAGE = $null; POLYMATE_GENTLE_AI = $installer; POLYMATE_TEST_GENTLE_AI_FAIL = '1' }
    $run = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match "Gentle AI's installer .*gentle-ai\.ps1 failed \(exit 3: install failed: boom\)"
    (Invoke-Poly $sb @('doctor', '-Offline') -Environment $vars).Text | Should -Match "Gentle AI's installer .*gentle-ai\.ps1 failed"
  }

  It 'warns and finishes when the installer writes a settings.json that is not JSON' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'bad-settings-installer')
    $installer = Join-Path $TestDrive 'bad-settings-installer/installer/gentle-ai.ps1'
    New-GentleAiInstaller $installer
    $run = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer; POLYMATE_TEST_GENTLE_AI_BAD_SETTINGS = '1' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match "Gentle AI's installer .*gentle-ai\.ps1 could not be used \(.*settings\.json"
    Get-Content -Raw (Join-Path $sb.Home 'CLAUDE.md') | Should -Not -Match 'gentle-ai:persona'
    Get-Content -Raw (Join-Path $sb.Home 'CLAUDE.md') | Should -Match '# polymate'
  }

  It 'stops an installer that does not finish in time, warns and finishes' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'hanging-installer')
    $installer = Join-Path $TestDrive 'hanging-installer/installer/gentle-ai.ps1'
    New-GentleAiInstaller $installer
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $run = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer; POLYMATE_TEST_GENTLE_AI_HANG = '1'; POLYMATE_GENTLE_AI_TIMEOUT = '3' }
    $watch.Stop()
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match "Gentle AI's installer .*gentle-ai\.ps1 did not finish in 3 s and was stopped"
    $watch.Elapsed.TotalSeconds | Should -BeLessThan 120
    Get-Content -Raw (Join-Path $sb.Home 'CLAUDE.md') | Should -Match '# polymate'
  }

  It 'names an agent the installer was expected to write and did not' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'partial-installer')
    $installer = Join-Path $TestDrive 'partial-installer/installer/gentle-ai.ps1'
    New-GentleAiInstaller $installer
    $run = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_AI = $installer; POLYMATE_TEST_GENTLE_AI_SKIP = 'review-refuter' }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'Gentle Shell has no agents/review-refuter\.md that Claude Code can use'
    Join-Path $sb.Home 'agents/review-risk.md' | Should -Exist
  }

  It 'finds the newest installer the package carries' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'packaged-installer')
    $name = if ($IsWindows) { 'gentle-ai.exe' } else { 'gentle-ai' }
    foreach ($version in 'v5.1.0', 'v5.10.0', 'v5.9.2') {
      $dir = Join-Path $sb.GentlePackage ".gentle-ai/$version"
      New-Item -ItemType Directory -Force -Path $dir | Out-Null
      Set-Content -LiteralPath (Join-Path $dir $name) -Value ''
    }
    $run = Invoke-Poly $sb @('install', '-SkipPlugins', '-DryRun')
    # An empty file is no program: the run says the newest one failed.
    $run.Text | Should -Match "Gentle AI's installer \S*v5\.10\.0\S* failed"
    $run.Text | Should -Not -Match 'was not found'
  }
}

Describe 'Gentle Shell missing or out of scope' {
  It 'copies nothing without a package, names what is missing, and keeps what an earlier install copied' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'no-gentle')
    New-Item -ItemType Directory -Force -Path (Join-Path $sb.Home 'skills/judgment-day') | Out-Null
    Set-Content -LiteralPath (Join-Path $sb.Home 'skills/judgment-day/SKILL.md') -Value "---`nname: judgment-day`n---`nan earlier copy"
    $none = @{ POLYMATE_GENTLE_PACKAGE = $null }
    $run = Invoke-Poly $sb @('install', '-SkipPlugins', '-Prune') -Environment $none
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'Gentle Shell was not found, so these were not installed: [^\n]*skills/chained-pr, '
    $run.Text | Should -Match 'not installed: [^\n]*skills/tui-design'
    $run.Text | Should -Match 'agents/jd-fix-agent\.md'
    $run.Text | Should -Not -Match 'not installed: [^\n]*skills/judgment-day'
    $run.Text | Should -Not -Match 'only on this machine: skills/judgment-day'
    Get-Content -Raw (Join-Path $sb.Home 'skills/judgment-day/SKILL.md') | Should -Match 'an earlier copy'
    Join-Path $sb.Home 'agents/jd-judge-a.md' | Should -Not -Exist
    (Invoke-Poly $sb @('doctor', '-Offline') -Environment $none).Text | Should -Match 'Gentle Shell was not found, so these were not installed'
  }

  It "leaves a Gentle Shell mcp.json that is not valid JSON alone, with a warning, in install and doctor" {
    $sb = New-PolySandbox (Join-Path $TestDrive 'gentle-bad-mcp')
    $gentle = Join-Path $TestDrive 'gentle-bad-mcp/gentle-home'
    New-Item -ItemType Directory -Force -Path $gentle | Out-Null
    Set-Content -LiteralPath (Join-Path $gentle 'mcp.json') -Value '{ bad' -NoNewline
    $vars = @{ POLYMATE_GENTLE_DIR = $gentle }
    $run = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'mcp\.json is not valid: its MCP servers were left as they are'
    Get-Content -Raw (Join-Path $gentle 'mcp.json') | Should -Be '{ bad'
    $doctor = Invoke-Poly $sb @('doctor', '-Offline') -Environment $vars
    $doctor.Text | Should -Match 'mcp\.json is not valid'
  }

  It 'converts an agent whatever the shape of its tools list, and leaves out one with no tool Claude Code knows' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'gentle-agents')
    $agents = Join-Path $sb.GentlePackage 'assets/agents'
    # A list at column 0 with CRLF line endings, no tools key (every tool), and only unknown tools.
    [IO.File]::WriteAllText((Join-Path $agents 'jd-judge-a.md'), "---`r`nname: jd-judge-a`r`ndescription: Judge.`r`ntools:`r`n- read`r`n- bash`r`n---`r`n`r`nBody.`r`n")
    [IO.File]::WriteAllText((Join-Path $agents 'jd-judge-b.md'), "---`nname: jd-judge-b`ndescription: Judge.`n---`n`nBody.`n")
    [IO.File]::WriteAllText((Join-Path $agents 'jd-fix-agent.md'), "---`nname: jd-fix-agent`ndescription: Fixer.`ntools: [codemode]`n---`n`nBody.`n")
    $run = Invoke-Poly $sb @('install', '-SkipPlugins')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $a = [IO.File]::ReadAllText((Join-Path $sb.Home 'agents/jd-judge-a.md'))
    $a | Should -Match '(?m)^tools: Read, Bash$'
    $a | Should -Not -Match '(?m)^- '
    $a.Contains("`r") | Should -BeFalse
    $b = [IO.File]::ReadAllText((Join-Path $sb.Home 'agents/jd-judge-b.md'))
    $b | Should -Not -Match '(?m)^tools:'
    $b | Should -Match '(?m)^model: sonnet$'
    Join-Path $sb.Home 'agents/jd-fix-agent.md' | Should -Not -Exist
    $run.Text | Should -Match 'Gentle Shell has no agents/jd-fix-agent\.md that Claude Code can use'
  }

  It 'warns when the package it was given is not there' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'gentle-gone')
    $run = Invoke-Poly $sb @('install', '-SkipPlugins') -Environment @{ POLYMATE_GENTLE_PACKAGE = (Join-Path $TestDrive 'gentle-gone/nowhere') }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Match 'Gentle Shell was not found at'
    Join-Path $sb.Home 'agents/jd-judge-a.md' | Should -Not -Exist
  }

  It "leaves Gentle Shell's folder alone for a project" {
    $sb = New-PolySandbox (Join-Path $TestDrive 'gentle-project')
    $project = Join-Path $TestDrive 'gentle-project/app'
    $gentle = Join-Path $TestDrive 'gentle-project/gentle-home'
    New-Item -ItemType Directory -Force -Path $project, $gentle | Out-Null
    $run = Invoke-Poly $sb @('install', '-SkipPlugins', '-Project', $project) -Environment @{ POLYMATE_GENTLE_DIR = $gentle }
    $run.ExitCode | Should -Be 0 -Because $run.Text
    Join-Path $gentle 'skills' | Should -Not -Exist
    Join-Path $gentle 'mcp.json' | Should -Not -Exist
  }
}

Describe 'commands of your own' {
  It 'leaves a command poly does not ship alone: no warning, -Prune keeps it, export does not take it' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'own-command')
    $own = Join-Path $sb.Home 'commands/own.md'
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $own) | Out-Null
    Set-Content -LiteralPath $own -Value 'My own command.'
    $run = Invoke-Poly $sb @('install', '-SkipPlugins', '-Prune')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $run.Text | Should -Not -Match 'commands/own\.md'
    $own | Should -Exist
    Join-Path $sb.Home 'commands/rdd.md' | Should -Exist
    (Invoke-Poly $sb @('doctor', '-Offline')).Text | Should -Not -Match 'commands/own\.md'
    (Invoke-Poly $sb @('export')).ExitCode | Should -Be 0
    Join-Path $sb.Repo 'claude/commands/own.md' | Should -Not -Exist
    Join-Path $sb.Repo 'claude/commands/rdd.md' | Should -Exist
  }

  It "keeps a repository command poly does not ship on export, without calling it gone" {
    $sb = New-PolySandbox (Join-Path $TestDrive 'repo-command')
    $deploy = Join-Path $sb.Repo 'claude/commands/deploy.md'
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $deploy) | Out-Null
    Set-Content -LiteralPath $deploy -Value 'The repository deploy command.'
    (Invoke-Poly $sb @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    $export = Invoke-Poly $sb @('export')
    $export.ExitCode | Should -Be 0 -Because $export.Text
    $export.Text | Should -Not -Match 'commands/deploy\.md'
    Get-Content -Raw $deploy | Should -Match 'The repository deploy command\.'
    Join-Path $sb.Repo 'claude/commands/rdd.md' | Should -Exist
  }
}

Describe 'after the rename from batrix' {
  It 'takes over the CLAUDE.md section an older install marked float: and keeps your own text' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'renamed-section')
    $claudeMd = Join-Path $sb.Home 'CLAUDE.md'
    $note = '<!-- batrix manages this section and replaces it on install. Write your own rules outside it. -->'
    [IO.File]::WriteAllText($claudeMd, "# My rules`n`nAlways be kind.`n`n<!-- float:start -->`n$note`n# batrix-ai`nold rules`n<!-- float:end -->`n")
    $run = Invoke-Poly $sb @('install', '-SkipPlugins')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $text = [IO.File]::ReadAllText($claudeMd)
    $text | Should -Match 'Always be kind'
    $text | Should -Not -Match 'float:|batrix|old rules'
    ([regex]::Matches($text, '<!-- poly:start -->')).Count | Should -Be 1
    (Invoke-Poly $sb @('doctor', '-Offline')).ExitCode | Should -Be 0
  }

  It 'reads the choices an older install saved in float.local.json and saves them under the new name' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'renamed-choices')
    $state = Join-Path $TestDrive 'renamed-choices/app-data/kit'
    New-Item -ItemType Directory -Force -Path $state | Out-Null
    Write-TestJson (Join-Path $state 'float.local.json') ([ordered]@{ language = 'en'; persona = 'neutral' })
    $vars = @{ POLYMATE_STATE_DIR = $state }
    $choices = ((Invoke-Poly $sb @('api', 'state') -Environment $vars).Text | ConvertFrom-Json -AsHashtable)['choices']
    $choices['persona'] | Should -Be 'neutral'
    Join-Path $state 'poly.local.json' | Should -Not -Exist
    $file = Join-Path $TestDrive 'renamed-choices/choices.json'
    Write-TestJson $file $choices
    $run = Invoke-Poly $sb @('api', 'save', $file) -Environment $vars
    $run.ExitCode | Should -Be 0 -Because $run.Text
    (Read-TestJson (Join-Path $state 'poly.local.json'))['persona'] | Should -Be 'neutral'
  }

  It 'counts a skill whose source marker has the former name as installed by poly' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'renamed-marker')
    (Invoke-Poly $sb @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    $skill = Join-Path $sb.Home 'skills/demo'
    Move-Item -LiteralPath (Join-Path $skill '.poly-source.json') -Destination (Join-Path $skill '.float-source.json')
    $doctor = Invoke-Poly $sb @('doctor', '-Offline')
    $doctor.ExitCode | Should -Be 0 -Because $doctor.Text
  }

  It 'removes the batrix command an older install wrote once its batrix.ps1 is gone, and leaves one that is not its own' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'renamed-command')
    $former = Join-Path $sb.Bin $(if ($IsWindows) { 'batrix.cmd' } else { 'batrix' })
    [IO.File]::WriteAllText($former, "@echo off`r`npwsh -NoProfile -File `"C:\old\kit\batrix.ps1`" %*`r`n")
    $run = Invoke-Poly $sb @('install', '-SkipPlugins')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $former | Should -Not -Exist
    # One that names this kit's own former script goes even while that file is still there.
    $own = Join-Path $sb.Repo 'batrix.ps1'
    [IO.File]::WriteAllText($own, '')
    [IO.File]::WriteAllText($former, "#!/bin/sh`nexec pwsh -NoProfile -File '$($own.Replace("'", "'\''"))' `"`$@`"`n")
    (Invoke-Poly $sb @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    $former | Should -Not -Exist
    Remove-Item -LiteralPath $own
    [IO.File]::WriteAllText($former, "#!/bin/sh`necho someone else's batrix`n")
    (Invoke-Poly $sb @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    $former | Should -Exist
  }

  It 'keeps a batrix command that runs a batrix.ps1 still there elsewhere' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'renamed-command-elsewhere')
    $former = Join-Path $sb.Bin $(if ($IsWindows) { 'batrix.cmd' } else { 'batrix' })
    # A percent sign cmd.exe doubles and a quote sh escapes, both read back.
    $elsewhere = Join-Path $TestDrive "renamed-command-elsewhere/other 50% kit's/batrix.ps1"
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $elsewhere) | Out-Null
    [IO.File]::WriteAllText($elsewhere, "Write-Output 'another batrix'`n")
    [IO.File]::WriteAllText($former, "@echo off`r`npwsh -NoProfile -File `"$($elsewhere.Replace('%', '%%'))`" %*`r`n")
    $run = Invoke-Poly $sb @('install', '-SkipPlugins')
    $run.ExitCode | Should -Be 0 -Because $run.Text
    $former | Should -Exist
    $quoted = $elsewhere.Replace("'", "'\''")
    [IO.File]::WriteAllText($former, "#!/bin/sh`nexec pwsh -NoProfile -File '$quoted' `"`$@`"`n")
    (Invoke-Poly $sb @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    $former | Should -Exist
    Remove-Item -LiteralPath $elsewhere
    (Invoke-Poly $sb @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    $former | Should -Not -Exist
  }

  It 'gives export the content of a CLAUDE.md an older install wrote whole, with its float: marks as poly:' {
    $sb = New-PolySandbox (Join-Path $TestDrive 'renamed-old-kind')
    (Invoke-Poly $sb @('install', '-SkipPlugins')).ExitCode | Should -Be 0
    [IO.File]::WriteAllText((Join-Path $sb.Home 'CLAUDE.md'), "# batrix-ai`n`nold rules`n`n<!-- float:verbosity -->`nsay little`n<!-- /float:verbosity -->`n")
    $export = Invoke-Poly $sb @('export')
    $export.ExitCode | Should -Be 0 -Because $export.Text
    $repoMd = Get-Content -Raw (Join-Path $sb.Repo 'claude/CLAUDE.md')
    $repoMd | Should -Not -Match 'float:'
    $repoMd | Should -Match '(?s)<!-- poly:verbosity -->.*<!-- /poly:verbosity -->'
  }
}
