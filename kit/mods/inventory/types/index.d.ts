export type Kind = 'mod' | 'plugin' | 'skill'

export type Item = {
  /** Stable key: `<kind>:<name>@<origin>`. */
  id: string
  kind: Kind
  name: string
  /** Where it comes from: a marketplace, "user", "dev" or the owning plugin. */
  origin: string
  version: string
  description: string
  /** The folder holding it, absolute. */
  path: string
  /** The file whose text is sent to the model when explaining it. */
  docPath: string
  /** Where a skill installed by float-ai came from, read from its `.float-source.json`. */
  source: Source | null
}

export type Source = {
  repo: string
  /** The commit installed. */
  ref: string
  /** The float-ai checkout that installed it, whose float.ps1 updates it. */
  workspace: string
}

export type Update =
  | { status: 'checking' }
  | { status: 'current' }
  | { status: 'available'; latest: string }
  | { status: 'updating' }
  | { status: 'error'; text: string }

export type Explanation =
  | { status: 'loading' }
  | { status: 'done'; text: string }
  | { status: 'error'; text: string }

export type View = {
  tab: Kind
  page: number
  /** The id of the item whose details are shown, or null for the list. */
  selected: string | null
}

declare module 'claude-code' {
  interface PluginState {
    inventory: {
      items: Shaped<Item[]>
      view: Shaped<View>
      explanations: Shaped<Record<string, Explanation>>
      updates: Shaped<Record<string, Update>>
    }
  }
}
