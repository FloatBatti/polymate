# prompt-polish

A Claude Code mod that rewrites a rough prompt into a clear, structured one before you send it. It works in the desktop app and the terminal.

Install it with float-ai: pick **prompt-polish** in the **Plugins and mods** step of `float-ai setup`, or run `float-ai install` to install everything the repository lists. Restart Claude Code afterwards.

- **✦ Refine prompt** sits in the row right above the prompt box. Write your draft, press it, and the draft is replaced by the refined version. Nothing is sent: you review it, then press Enter.
- **Undo** puts your own draft back; **Keep** closes the offer. Sending or clearing the box closes it too.
- `/refine <your draft>` does the same from the prompt and puts the result in the box. Use it where the button cannot read the box.

What the rewrite does: it keeps your language and intent, states the goal first, then adds context, constraints and what "done" looks like only where your draft implies them. It replaces vague references ("this", "lo de antes") with the names they point to in the current conversation, adds no requirements of its own, and keeps a one-line ask short.

Safe by design: if you edit the draft while it is being refined, your edit wins and nothing is replaced. **Cancel** stops a refinement in progress.

Cost: each refinement is one model call on your Claude usage. It runs on the current conversation at low effort, reusing its prompt cache, so it can resolve what your draft refers to. Before the first reply of a session, or while Claude is working, it uses Haiku on the draft alone. Nothing runs until you press the button or type `/refine`.
