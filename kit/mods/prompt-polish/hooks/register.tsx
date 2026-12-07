import { atom, read, update } from 'claude-code'
import type { EngineInterface, Register } from 'claude-code'

import type { PolishStatus } from '../types'

const status = atom({ plugin: 'prompt-polish', key: 'status' } as const, 'idle' as PolishStatus)
const original = atom({ plugin: 'prompt-polish', key: 'original' } as const, null as string | null)
const error = atom({ plugin: 'prompt-polish', key: 'error' } as const, null as string | null)

// Drafts shorter than this are not refined: there is nothing to structure yet.
const MIN_LENGTH = 12

const RULES = `You rewrite a draft prompt that a person is about to send to Claude Code, an AI coding agent.
Rewrite it so the agent understands it at once:
- Keep the draft's language (Spanish stays Spanish) and its intent. Never answer or carry out the request.
- State the goal first, in one sentence. Then, only where the draft implies them: context (files, names, what was tried), constraints, and what "done" looks like.
- Replace vague references ("this", "that thing", "lo de antes") with the concrete names they point to when the context makes them clear; otherwise leave them.
- Add no requirements, steps or opinions the draft does not imply. Keep a short request short: a one-line ask stays one or two lines.
- Use a short list only when the draft holds several separate points.
Reply with the rewritten prompt alone: no preamble, no quotes, no code fences, no explanation.`

// A reply wrapped in a code fence or quotes, as models sometimes send it, unwrapped.
function clean(text: string): string {
  let out = text.trim()
  const fenced = /^```[a-zA-Z]*\n([\s\S]*?)\n```$/.exec(out)
  if (fenced?.[1] !== undefined) out = fenced[1].trim()
  if (out.length > 1 && out.startsWith('"') && out.endsWith('"')) out = out.slice(1, -1).trim()
  return out
}

type Polished = { text: string } | { error: string }

// The draft rewritten. The session's own transcript first, so the rewrite can name what
// "this" points to; before the first turn ends (or during one) there is none, and a small
// model works alone.
async function polish($: EngineInterface, draft: string, signal?: AbortSignal): Promise<Polished> {
  let reply = await $.model.fork({ prompt: `${RULES}\n\nThe draft:\n<draft>\n${draft}\n</draft>`, effort: 'low' })
  if (!reply.isAnswered && reply.reason === 'nothing-to-fork') {
    reply = await $.model.complete(
      { model: 'haiku', system: RULES, prompt: `<draft>\n${draft}\n</draft>`, maxTokens: 2048 },
      signal ? { signal } : undefined,
    )
  }
  if (!reply.isAnswered) {
    if (reply.reason === 'aborted') return { error: 'Cancelled.' }
    if (reply.reason === 'api-error') {
      // The kind and status say whether waiting helps: a rate limit is the account's usage limit.
      if (reply.status === null) return { error: 'Could not refine the prompt: the API sent no response. Try again.' }
      const why = reply.error === 'rate_limit' ? 'the usage limit is reached, try again when it resets'
        : reply.error === 'overloaded' ? 'the API is overloaded, try again in a moment'
        : reply.error === 'authentication_failed' ? 'the login failed, run /login'
        : reply.error
      return { error: `Could not refine the prompt: ${why} (API error ${reply.status}).` }
    }
    return { error: `Could not refine the prompt (${reply.reason}).` }
  }
  const text = clean(reply.text)
  return text === '' ? { error: 'The model sent back an empty prompt.' } : { text }
}

// Back to the Refine button, with no draft to restore and no error.
async function reset($: EngineInterface) {
  await update($, status, () => 'idle' as PolishStatus)
  await update($, original, () => null)
  await update($, error, () => null)
}

export const register: Register = on => {
  // Each refinement gets a number; Cancel or a newer one makes an older reply stale.
  let run = 0
  let stop = new AbortController()

  on('session.start', async ($, e, next) => {
    await $.command.register({
      name: 'refine',
      description: 'Rewrite a rough prompt into a clearer one and put it in the prompt box: /refine <your draft>',
    })
    return next(e)
  })

  // `/refine <draft>` works where the prompt box cannot be read, as in the desktop app.
  on('command.run', { command: 'refine' }, async ($, e) => {
    const draft = e.args.trim()
    if (draft.length < MIN_LENGTH) {
      return { text: 'Type your draft after the command: /refine <your draft>', isTextDisplayOnly: true }
    }
    const result = await polish($, draft)
    if ('error' in result) return { text: result.error, isTextDisplayOnly: true }
    const filled = await $.prompt.fill({ text: result.text, mode: 'replace' })
    return {
      text: filled.isFilled
        ? 'Refined prompt put in the prompt box. Review it, then send.'
        : `Refined prompt (copy it into the box):\n\n${result.text}`,
      isTextDisplayOnly: true,
    }
  })

  // A sent prompt ends the Undo offer, any old error and a refinement still running: the
  // next draft is a new one. The desktop app reports no edits to the box, so this is the
  // only reset it gets.
  on('prompt.submit', async ($, e, next) => {
    run++
    stop.abort()
    await reset($)
    return next(e)
  })

  on('prompt.change', async ($, e, next) => {
    // A cleared draft ends the Undo offer and any old error.
    if (e.text.trim() === '' && (await read($, status)) !== 'working') await reset($)
    return next(e)
  })

  // The band above the prompt stacks one row per plugin: this one goes last, right on
  // top of the box, whatever order the plugins loaded in.
  on('ui.render', { component: 'AbovePromptList' }, ($, e, next) => {
    const mine = e.props.rows.filter(row => row.plugin === 'prompt-polish')
    const others = e.props.rows.filter(row => row.plugin !== 'prompt-polish')
    return next({ ...e, props: { ...e.props, rows: [...others, ...mine] } })
  })

  // One small row above the prompt box. The button stays while the box is empty: the
  // desktop app does not report what is typed, and a click on an empty box only says so.
  on('ui.render', { component: 'AbovePrompt' }, async ($, e, next) => {
    if (e.props.hasSurvey) return next(e)
    const state = await read($, status)
    const problem = await read($, error)
    const { Box, Button, Text } = $.ui.resolve(e)

    const fail = async (message: string) => {
      await update($, error, () => message)
      await update($, status, () => 'failed' as PolishStatus)
    }

    const refine = async () => {
      const box = await $.prompt.read()
      const draft = box.text
      if (draft.trim().length < MIN_LENGTH) {
        await fail('Nothing to refine yet: write a longer draft, or type /refine followed by it.')
        return
      }
      const mine = ++run
      stop = new AbortController()
      await update($, original, () => draft)
      await update($, error, () => null)
      await update($, status, () => 'working' as PolishStatus)

      const result = await polish($, draft, stop.signal)
      if (mine !== run) return
      if ('error' in result) {
        await fail(result.error)
        return
      }
      // Never overwrite what the person typed while the model worked.
      const now = await $.prompt.read()
      if (now.text !== draft) {
        await fail('The draft changed while refining, so it was left as it is.')
        return
      }
      const filled = await $.prompt.fill({ text: result.text, mode: 'replace' })
      if (!filled.isFilled) {
        await fail('The prompt box did not take the refined text.')
        return
      }
      await update($, status, () => 'done' as PolishStatus)
    }

    const cancel = async () => {
      run++
      stop.abort()
      await update($, status, () => 'idle' as PolishStatus)
    }

    const undo = async () => {
      const before = await read($, original)
      if (before !== null) await $.prompt.fill({ text: before, mode: 'replace' })
      await update($, original, () => null)
      await update($, status, () => 'idle' as PolishStatus)
    }

    const keep = async () => {
      await update($, original, () => null)
      await update($, error, () => null)
      await update($, status, () => 'idle' as PolishStatus)
    }

    if (state === 'working') {
      return (
        <Box>
          <Text dimColor>Refining… </Text>
          <Button key="cancel" label="Cancel" onPress={cancel} />
        </Box>
      )
    }
    if (state === 'done') {
      return (
        <Box>
          <Text dimColor>Prompt refined. </Text>
          <Button key="undo" label="Undo" onPress={undo} />
          <Text> </Text>
          <Button key="keep" label="Keep" onPress={keep} />
        </Box>
      )
    }
    if (state === 'failed') {
      return (
        <Box>
          <Text color="yellow">{problem ?? 'Could not refine the prompt.'} </Text>
          <Button key="dismiss" label="Dismiss" onPress={keep} />
        </Box>
      )
    }
    return <Button key="refine" label="✦ Refine prompt" onPress={refine} />
  })
}
