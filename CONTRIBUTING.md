# Contributing

Ochre is early and changes quickly. Open an issue before a large change.

Ochre ports T3 Code's behavior. A change that differs from it on purpose should say why.
[MAP.md](MAP.md) and [DECISIONS.md](DECISIONS.md) are the places to start.

Before a pull request:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p ochre-i18n -- generate --check   # if you changed interface text
```

Tests and UI checks use the scripted stand-ins (`ochre-fake-*`), so they need no agent account.
Use a throwaway `OCHRE_HOME` when trying things by hand. See
[dev/ui-scripts](dev/ui-scripts/README.md) for checking the window without opening it.

Keep one problem per pull request, and say which agent and model wrote it, if one did.
Contributions are under the [MIT license](LICENSE).
