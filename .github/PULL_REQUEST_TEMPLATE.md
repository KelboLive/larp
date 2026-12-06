## Summary

<!-- What problem does this change solve, and for whom? -->

## What changed

<!-- A short, concrete list. Call out behavior changes and any user-visible effects. -->

## How tested

<!--
List the commands you ran. For runtime changes, also state:
- GPU and driver version
- Windows version, or the Proton/Wine version
- launcher: series-s or series-x
- game build (for example 1.0.2.1)
- the exact steps and result
If you could not runtime-test, say so explicitly.
-->

```powershell
cargo check --workspace --all-targets
cargo test --workspace
```

Runtime validation:

<!-- Commands, hardware, and outcome. Write "not runtime-tested" if applicable. -->

## Scope / risk

<!--
What does this touch (crates, shaders, locales, CLI, docs)? What could break?
Are there performance, compatibility, or data-policy implications? Note any
follow-up work that is intentionally out of scope.
-->

## Checklist

- [ ] No game files, game-derived data, crash dumps, or logs with personal paths are included.
- [ ] `cargo check --workspace --all-targets` passes.
- [ ] `cargo test --workspace` passes, or the reason for any skipped/failing test is explained above.
- [ ] Documentation and all affected `locales/*.json` files are updated (if applicable).
- [ ] Any changed shader compiles with the normal build (`dxc.exe` available).
- [ ] No unrelated formatting changes, renames, or dependency bumps are included.
- [ ] Runtime changes state the hardware, launcher, and game build used for validation.
