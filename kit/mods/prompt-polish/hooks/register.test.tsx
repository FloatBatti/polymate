import { expect, test } from 'claude-code/testing'

const SURFACES = ['terminal', 'desktop'] as const
const DRAFT = 'fix the thing in the menu that breaks when there are no plugins'
const REFINED = 'Fix the setup menu crash when the plugin list is empty.'

// The row above the prompt box.
function band(surface: (typeof SURFACES)[number]) {
  return {
    plugin: 'prompt-polish',
    surface,
    component: 'AbovePrompt',
    props: { hasSurvey: false, isCollapsed: false, isWorking: false, maxRows: 10, bodyColumns: 80 } as never,
  } as const
}

// The person typing the draft: the engine raises prompt.change on every plugin.
async function type($: unknown, text: string) {
  const prompt = ($ as { prompt: { change: (e: unknown) => Promise<unknown> } }).prompt
  await prompt.change({ text, cursor: text.length, origin: { kind: 'edit' } })
}

for (const surface of SURFACES) {
  test(`${surface}: an empty box gets a notice, and nothing is asked of the model`, async ($, on) => {
    let asked = 0
    on('prompt.read', () => ({ value: { text: '', cursor: 0 } }) as never)
    on('model.fork', () => {
      asked++
      return { value: { isAnswered: false, reason: 'nothing-to-fork' } } as never
    })
    const ui = await $.ui.mount(band(surface))
    await ui.press({ key: 'refine' })
    expect(asked).toBe(0)
    expect(await ui.find({ key: 'dismiss' })).toBeDefined()
    await ui.unmount()
  })

  test(`${surface}: Refine replaces the draft, and Undo puts it back`, async ($, on) => {
    let box = DRAFT
    const asked: string[] = []
    on('prompt.change', (_, e) => ({ text: e.text }))
    on('prompt.read', () => ({ value: { text: box, cursor: box.length } }) as never)
    on('prompt.fill', (_, e) => {
      box = e.text
      return { isFilled: true, text: e.text, cursor: e.text.length }
    })
    on('model.fork', (_, e) => {
      asked.push(e.prompt)
      return { value: { isAnswered: true, text: '```\n' + REFINED + '\n```', usage: { input_tokens: 1, output_tokens: 1 } } } as never
    })

    await type($, DRAFT)
    const ui = await $.ui.mount(band(surface))
    await ui.press({ key: 'refine' })

    expect(asked.length).toBe(1)
    expect(asked[0]).toContain(DRAFT)
    expect(box).toBe(REFINED)
    expect(await ui.find({ key: 'undo' })).toBeDefined()

    await ui.press({ key: 'undo' })
    expect(box).toBe(DRAFT)
    await ui.unmount()
  })

  test(`${surface}: sending the refined prompt ends the Undo offer`, async ($, on) => {
    let box = DRAFT
    on('prompt.submit', (_, e) => ({ text: e.text }))
    on('prompt.change', (_, e) => ({ text: e.text }))
    on('prompt.read', () => ({ value: { text: box, cursor: box.length } }) as never)
    on('prompt.fill', (_, e) => {
      box = e.text
      return { isFilled: true, text: e.text, cursor: e.text.length }
    })
    on('model.fork', () => ({ value: { isAnswered: true, text: REFINED, usage: { input_tokens: 1, output_tokens: 1 } } }) as never)

    await type($, DRAFT)
    const ui = await $.ui.mount(band(surface))
    await ui.press({ key: 'refine' })
    expect(await ui.find({ key: 'undo' })).toBeDefined()

    // The desktop app reports no edits to the box, so the send is all the mod hears.
    const prompt = ($ as unknown as { prompt: { submit: (e: unknown) => Promise<unknown> } }).prompt
    await prompt.submit({ text: REFINED })
    expect(await ui.find({ key: 'undo' })).toBeUndefined()
    expect(await ui.find({ key: 'refine' })).toBeDefined()
    await ui.unmount()
  })

  test(`${surface}: falls back to haiku when there is no transcript yet`, async ($, on) => {
    let box = DRAFT
    const models: string[] = []
    on('prompt.change', (_, e) => ({ text: e.text }))
    on('prompt.read', () => ({ value: { text: box, cursor: box.length } }) as never)
    on('prompt.fill', (_, e) => {
      box = e.text
      return { isFilled: true, text: e.text, cursor: e.text.length }
    })
    on('model.fork', () => ({ value: { isAnswered: false, reason: 'nothing-to-fork' } }) as never)
    on('model.complete', (_, e) => {
      models.push(e.model)
      return { value: { isAnswered: true, text: REFINED, usage: { input_tokens: 1, output_tokens: 1 }, model: 'haiku' } } as never
    })

    await type($, DRAFT)
    const ui = await $.ui.mount(band(surface))
    await ui.press({ key: 'refine' })

    expect(models).toEqual(['haiku'])
    expect(box).toBe(REFINED)
    await ui.unmount()
  })

  test(`${surface}: a draft edited while refining is left alone`, async ($, on) => {
    let box = DRAFT
    const filled: string[] = []
    on('prompt.change', (_, e) => ({ text: e.text }))
    on('prompt.read', () => ({ value: { text: box, cursor: box.length } }) as never)
    on('prompt.fill', (_, e) => {
      filled.push(e.text)
      return { isFilled: true, text: e.text, cursor: e.text.length }
    })
    on('model.fork', () => {
      box = DRAFT + ' and also the list'
      return { value: { isAnswered: true, text: REFINED, usage: { input_tokens: 1, output_tokens: 1 } } } as never
    })

    await type($, DRAFT)
    const ui = await $.ui.mount(band(surface))
    await ui.press({ key: 'refine' })

    expect(filled).toEqual([])
    expect(box).toBe(DRAFT + ' and also the list')
    expect(await ui.find({ key: 'dismiss' })).toBeDefined()
    await ui.unmount()
  })

  test(`${surface}: /refine puts the refined draft in the box`, async ($, on) => {
    const filled: string[] = []
    on('prompt.fill', (_, e) => {
      filled.push(e.text)
      return { isFilled: true, text: e.text, cursor: e.text.length }
    })
    on('model.fork', () => ({ value: { isAnswered: false, reason: 'nothing-to-fork' } }) as never)
    on('model.complete', () => ({ value: { isAnswered: true, text: REFINED, usage: { input_tokens: 1, output_tokens: 1 }, model: 'haiku' } }) as never)

    const command = ($ as unknown as { command: { run: (e: unknown) => Promise<{ text?: string }> } }).command
    const out = await command.run({ command: 'refine', args: DRAFT })
    expect(filled).toEqual([REFINED])
    expect(out.text).toContain('prompt box')

    const empty = await command.run({ command: 'refine', args: '' })
    expect(empty.text).toContain('/refine <your draft>')
  })

  test(`${surface}: an API error says which one, and a rate limit says it is the usage limit`, async ($, on) => {
    const usage = { input_tokens: 0, output_tokens: 0 }
    let error = { isAnswered: false, reason: 'api-error', status: 429, error: 'rate_limit', usage }
    on('model.fork', () => ({ value: error }) as never)
    const command = ($ as unknown as { command: { run: (e: unknown) => Promise<{ text?: string }> } }).command

    const limited = await command.run({ command: 'refine', args: DRAFT })
    expect(limited.text).toContain('usage limit')
    expect(limited.text).toContain('429')

    error = { isAnswered: false, reason: 'api-error', status: null, error: 'unknown', usage }
    const dropped = await command.run({ command: 'refine', args: DRAFT })
    expect(dropped.text).toContain('no response')
  })
}
