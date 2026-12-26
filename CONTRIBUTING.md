# Contributing

agora-mesh is in early development. [ARCHITECTURE.md](ARCHITECTURE.md) describes what is built; its last section lists what is missing, which is a good place to look for something to do.

## Ground rules

- **Keep the description true.** A change in behaviour changes `ARCHITECTURE.md` in the same pull request. What is not built goes into its "Not built" section, not into the text above it.
- **No MCP.** Agents reach agora-mesh through the `agora` command only.
- **Measure token claims.** A statement about token use needs the command that produced the number and the Claude Code version it ran on.
- **Security-relevant changes** (rights, approval, what leaves a machine, anything that puts a string from a peer into a path or a command) need their own pull request and a note on the risk.
- Keep pull requests small and focused on one thing.

## Development

Rust, stable toolchain.

```
cargo build
cargo test                     # unit tests
tests/e2e-local.sh             # network: join, approval, reconnect, revoke
tests/e2e-rooms.sh             # rooms, budgets, work phase, takeover
tests/e2e-memory.sh            # shared memory
tests/e2e-everyday.sh          # ask, delegate, review, peers, late joiners, lost peers
tests/e2e-harness.sh           # harness profiles: other model services, other agents (needs python3)
tests/e2e-security.sh          # control port, file permissions, limited peers, block list (needs python3)
tests/e2e-demo.sh              # agora demo: finishes, leaves nothing behind, survives Ctrl-C
tests/e2e-launcher.sh          # the launcher downloads, checks and refuses (needs python3)
tests/e2e-launcher.ps1         # the same on Windows, for both launchers, and the hook (needs python and Git)
```

Most end-to-end scripts start two or three daemons on one machine and need network access, because the daemons find each other through iroh's public servers. They use no tokens: `tests/fake-claude.sh` stands in for Claude and answers from a script. Its switches (`FAKE_STUBBORN`, `FAKE_ASK`, `FAKE_SPLIT`, `FAKE_LIMIT`, `FAKE_DELAY`) are described at the top of the file. `tests/fake-acp.py` does the same for an agent that speaks the Agent Client Protocol.

To try something by hand without touching your own setup, give each daemon its own directory:

```
AGORA_HOME=/tmp/a target/debug/agora setup --name A
AGORA_HOME=/tmp/b target/debug/agora setup --name B
```

`AGORA_CLAUDE_ARGS="--model haiku"` keeps real sessions cheap while testing. The other environment variables are listed in `ARCHITECTURE.md`, section 2.

The figures in the README, the animation included, are drawn by `python3 docs/img/make_figures.py` (needs matplotlib and Pillow) from the numbers in `docs/measurements`. Change the numbers there and in the script together, and look at the images before committing them. The terminal recording is made by `python3 docs/img/make_demo_gif.py target/release/agora` from a real `agora demo`.

A change to how rooms behave should come with a check in one of the scripts. A claim that something works with real sessions should say so in the pull request, with what was run.

## Reporting security problems

Please do not open a public issue. Use GitHub's private vulnerability reporting on this repository.

## License

By contributing you agree that your contribution is licensed under the [MIT License](LICENSE).
