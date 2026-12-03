# Agent instructions

- Work in a dedicated Git worktree on a task branch. Keep edits and commits scoped to the task. Merge or push only with explicit authorization.
- Put every runtime behavior change behind a switch that defaults off. Test the default path and the enabled path. Document the switch and its default alongside the change.
- Run the relevant tests and report the exact commands and outcomes. Use the [verification commands](README.md#verification) for workspace checks and run `cargo xtask policy` for documentation or asset changes.
- Never start the title or `victory.exe` during agent-run benchmarks. Analyze existing benchmark logs or have a human operator perform a live run. Record the build, hardware, scene, profile, settings, and measurements used for comparisons.
- Use neutral names for the title and omit the developer, publisher, and PC owner's personal details from repository files, logs, and commit messages. Follow the [asset policy](docs/asset-policy.md) and preserve required copyright and license notices.
