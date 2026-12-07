export type PolishStatus = 'idle' | 'working' | 'done' | 'failed'

declare module 'claude-code' {
  interface PluginState {
    'prompt-polish': {
      status: PolishStatus
      original: string | null
      error: string | null
    }
  }
}
