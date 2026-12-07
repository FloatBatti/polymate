import { expect, test } from 'claude-code/testing'
import type { TestBody } from 'claude-code/testing'

const HOME = 'C:/Users/me'
const OLD = '1111111aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
const NEW = '2222222bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'
const CLAUDE = `${HOME}/.claude`

// A small fake setup: one installed mod with a skill, one plain plugin, one user skill.
const FILES: Record<string, string> = {
  [`${CLAUDE}/plugins/installed_plugins.json`]: JSON.stringify({
    version: 2,
    plugins: {
      'filetree@claude-code-filetree': [{ installPath: 'C:\\Users\\me\\.claude\\plugins\\cache\\filetree' }],
      'brag@brag': [{ installPath: 'C:\\Users\\me\\.claude\\plugins\\cache\\brag' }],
    },
  }),
  [`${CLAUDE}/plugins/cache/filetree/.claude-plugin/plugin.json`]: JSON.stringify({
    name: 'filetree',
    version: '0.9.2',
    description: 'A live file tree beside the chat',
  }),
  [`${CLAUDE}/plugins/cache/filetree/hooks/hooks.json`]: JSON.stringify({ modules: ['./register.tsx'] }),
  [`${CLAUDE}/plugins/cache/filetree/README.md`]: '# filetree\nShows files Claude touches.',
  [`${CLAUDE}/plugins/cache/filetree/skills/tree-help/SKILL.md`]:
    '---\nname: tree-help\ndescription: >\n  Explains the file tree\n  and its colors.\n---\nBody',
  [`${CLAUDE}/plugins/cache/brag/.claude-plugin/plugin.json`]: JSON.stringify({
    name: 'brag',
    version: '0.5.0',
    description: 'Launch videos from your project',
  }),
  [`${CLAUDE}/skills/my-skill/SKILL.md`]: '---\nname: my-skill\ndescription: "My own skill"\nmetadata:\n  version: "1.7"\n---\n',
  [`${CLAUDE}/skills/anatomy/SKILL.md`]: '---\nname: anatomy\ndescription: Isometric figures\n---\n',
  [`${CLAUDE}/skills/anatomy/.float-source.json`]: JSON.stringify({
    repo: 'https://github.com/someone/anatomy.git',
    path: '',
    ref: OLD,
    workspace: 'C:/Users/me/Documents/float-ai',
  }),
}

const DIRS: Record<string, string[]> = {
  [`${CLAUDE}/plugins/cache/filetree/skills`]: ['tree-help'],
  [`${CLAUDE}/skills`]: ['my-skill', 'anatomy'],
}

const PANE = (surface: 'terminal' | 'desktop') =>
  ({
    plugin: 'inventory',
    surface,
    component: 'Pane',
    requestId: 'inventory',
    props: {
      title: 'Inventory',
      isFocused: true,
      bodyColumns: 60,
      placement: 'dock',
      scroll: { offset: 0, bodyRows: 30 },
      view: {},
    },
  }) as const

const USAGE = { input_tokens: 1, output_tokens: 1, cache_read_input_tokens: 0, cache_creation_input_tokens: 0 }

const RUN = {
  command: 'inventory',
  args: '',
  origin: { kind: 'composer' },
  presentation: { isFullscreen: true, columns: 120 },
} as const

type Ask = { model: string; prompt: unknown }
type Run = { argv: readonly string[]; cwd: string | undefined }

// The engine hands paths over in the platform's own spelling.
const norm = (path: string) => path.replace(/\\/g, '/')

type Setup = {
  files: Record<string, string>
  dirs: Record<string, string[]>
  /** What `float.ps1 skills` does to the fake setup; returns its exit code. */
  onUpdate?: (files: Record<string, string>) => number
}

function engine(
  on: Parameters<TestBody>[1],
  asks: Ask[],
  store: Map<string, unknown>,
  runs: Run[] = [],
  setup: Setup = { files: { ...FILES }, dirs: { ...DIRS } },
) {
  const { files, dirs } = setup
  on('process.run', (_, e) => {
    runs.push({ argv: e.argv, cwd: e.init?.cwd })
    const exitCode = e.argv[0] === 'pwsh' && setup.onUpdate ? setup.onUpdate(files) : 0
    // float.ps1 prints its warnings with the rest of its output, last.
    const stdout =
      e.argv[1] === 'ls-remote'
        ? `${NEW}\tHEAD\n`
        : exitCode === 0
          ? 'updated\n'
          : 'updated anatomy\n! could not reach https://github.com/someone/archify.git\n'
    return { value: { exitCode, stdout, stderr: '', isStdoutTruncated: false, isStderrTruncated: false } }
  })
  on('ui.toast', () => ({ value: undefined }))
  on('env.get', (_, e) => ({ value: e.name === 'USERPROFILE' ? 'C:\\Users\\me' : undefined }))
  on('fs.read', (_, e) => {
    const text = files[norm(e.path)]
    if (text === undefined) throw new Error(`ENOENT ${e.path}`)
    return { value: text }
  })
  on('fs.exists', (_, e) => ({ value: norm(e.path) in files }))
  on('fs.list', (_, e) => {
    const names = dirs[norm(e.path)]
    if (names === undefined) throw new Error(`ENOENT ${e.path}`)
    return { value: names.map(name => ({ name, kind: 'dir' as const, size: 0, mtimeMs: 0, isLink: false })) }
  })
  on('command.register', () => ({ value: { command: 'inventory' } }))
  on('ui.open', () => ({ value: { isPlaced: true } }))
  on('session.start', (_, e) => ({ cwd: e.cwd }))
  on('store.get', (_, e) => ({ value: store.get(e.key) }))
  on('store.set', (_, e) => {
    store.set(e.key, e.value)
    return { value: { isSet: true, version: 1 } }
  })
  on('model.complete', (_, e) => {
    asks.push({ model: e.model, prompt: e.prompt })
    return { value: { isAnswered: true, text: 'Muestra un árbol de archivos.', usage: USAGE } }
  })
}

for (const surface of ['terminal', 'desktop'] as const) {
  test(`lists mods, plugins and skills apart (${surface})`, async ($, on) => {
    engine(on, [], new Map())
    await $.command.run(RUN)

    const ui = await $.ui.mount(PANE(surface))
    expect((await ui.find({ key: 'tab-mod' }))?.text).toBe('Mods (1)')
    expect((await ui.find({ key: 'tab-plugin' }))?.text).toBe('Plugins (1)')
    expect((await ui.find({ key: 'tab-skill' }))?.text).toBe('Skills (3)')
    expect((await ui.find({ key: 'mod:filetree@claude-code-filetree' }))?.text).toMatch(/filetree/)

    await ui.press({ key: 'tab-skill' })
    // A folded `description: >` reads as one line.
    expect((await ui.find({ key: 'skill:tree-help@filetree' }))?.text).toMatch(/Explains the file tree and its colors/)
    // A version in the front matter, or the installed commit for a float-ai skill.
    expect((await ui.find({ key: 'skill:my-skill@user' }))?.text).toMatch(/my-skill v1\.7/)
    expect((await ui.find({ key: 'skill:anatomy@user' }))?.text).toMatch(/anatomy @1111111/)
    await ui.unmount()
  })

  test(`a row opens its details and Haiku explains it once (${surface})`, async ($, on) => {
    const asks: Ask[] = []
    engine(on, asks, new Map())
    await $.command.run(RUN)

    const ui = await $.ui.mount(PANE(surface))
    await ui.press({ key: 'mod:filetree@claude-code-filetree' })
    expect(await ui.find({ type: 'Text', text: /mod · claude-code-filetree · v0\.9\.2/ })).toBeDefined()

    await ui.press({ key: 'explain' })
    expect(asks).toHaveLength(1)
    expect(asks[0]?.model).toBe('haiku')
    expect(String(asks[0]?.prompt)).toMatch(/Shows files Claude touches/)
    expect((await ui.find({ key: 'explain' }))?.text).toBe('Explain again')

    // Asking again reads the stored answer: no second model call.
    await ui.press({ key: 'explain' })
    expect(asks).toHaveLength(1)

    await ui.press({ key: 'back' })
    expect(await ui.find({ key: 'tab-mod' })).toBeDefined()
    await ui.unmount()
  })

  test(`checks float-ai skills for updates and runs float.ps1 skills (${surface})`, async ($, on) => {
    const runs: Run[] = []
    engine(on, [], new Map(), runs)
    await $.command.run(RUN)

    const ui = await $.ui.mount(PANE(surface))
    await ui.press({ key: 'tab-skill' })
    // Only skills float-ai installed can be checked.
    expect((await ui.find({ key: 'check' }))?.text).toBe('Check for updates (1)')
    expect(await ui.find({ key: 'update-all' })).toBeUndefined()

    await ui.press({ key: 'check' })
    expect(runs[0]?.argv).toEqual(['git', 'ls-remote', 'https://github.com/someone/anatomy.git', 'HEAD'])
    expect((await ui.find({ key: 'skill:anatomy@user' }))?.text).toMatch(/↑ update/)
    expect((await ui.find({ key: 'update-all' }))?.text).toBe('Update 1')

    await ui.press({ key: 'skill:anatomy@user' })
    expect(await ui.find({ type: 'Text', text: /Update available: 1111111 → 2222222/ })).toBeDefined()

    await ui.press({ key: 'update-one' })
    const call = runs.find(one => one.argv[0] === 'pwsh')
    expect(call?.argv).toEqual([
      'pwsh', '-NoProfile', '-NonInteractive', '-File', 'C:/Users/me/Documents/float-ai/float.ps1', 'skills', 'anatomy',
    ])
    expect(call?.cwd).toBe('C:/Users/me/Documents/float-ai')
    expect(await ui.find({ type: 'Text', text: /Up to date/ })).toBeDefined()
    await ui.unmount()
  })

  test(`a failed update marks only the skills it did not update (${surface})`, async ($, on) => {
    const runs: Run[] = []
    // A second float-ai skill, from another repository, installed by the same checkout.
    const files: Record<string, string> = {
      ...FILES,
      [`${CLAUDE}/skills/archify/SKILL.md`]: '---\nname: archify\ndescription: Diagrams\n---\n',
      [`${CLAUDE}/skills/archify/.float-source.json`]: JSON.stringify({
        repo: 'https://github.com/someone/archify.git',
        path: '',
        ref: OLD,
        workspace: 'C:/Users/me/Documents/float-ai',
      }),
    }
    const dirs = { ...DIRS, [`${CLAUDE}/skills`]: ['my-skill', 'anatomy', 'archify'] }
    // float.ps1 skills updates anatomy, cannot reach archify's repository, and exits 1.
    const onUpdate = (now: Record<string, string>) => {
      const path = `${CLAUDE}/skills/anatomy/.float-source.json`
      now[path] = JSON.stringify({ ...(JSON.parse(now[path]!) as Record<string, string>), ref: NEW })
      return 1
    }
    engine(on, [], new Map(), runs, { files, dirs, onUpdate })
    await $.command.run(RUN)

    const ui = await $.ui.mount(PANE(surface))
    await ui.press({ key: 'tab-skill' })
    await ui.press({ key: 'check' })
    expect((await ui.find({ key: 'update-all' }))?.text).toBe('Update 2')
    await ui.press({ key: 'update-all' })
    // One run for both, as they share the checkout that installed them.
    expect(runs.filter(one => one.argv[0] === 'pwsh').map(one => one.argv.slice(5))).toEqual([['skills', 'anatomy', 'archify']])

    await ui.press({ key: 'skill:anatomy@user' })
    expect(await ui.find({ type: 'Text', text: /Up to date/ })).toBeDefined()
    expect(await ui.find({ type: 'Text', text: /float\.ps1 skills failed/ })).toBeUndefined()
    await ui.press({ key: 'back' })
    await ui.press({ key: 'skill:archify@user' })
    expect(await ui.find({ type: 'Text', text: /float\.ps1 skills failed: ! could not reach/ })).toBeDefined()
    await ui.unmount()
  })
}
