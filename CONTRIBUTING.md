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
tests/e2e-stop.sh              # agora panic, agora stop, a killed daemon: what ends, and who is told
tests/e2e-harness.sh           # harness profiles: other model services, other agents (needs python3)
tests/e2e-security.sh          # control port, file permissions, limited peers, block list (needs python3)
tests/e2e-demo.sh              # agora demo: finishes, leaves nothing behind, survives Ctrl-C
tests/e2e-launcher.sh          # the launcher downloads, checks and refuses (needs python3)
tests/e2e-launcher.ps1         # the same on Windows, for both launchers, and the hook (needs python and Git)
tests/real-rights.sh           # not in CI, needs a login: what a real session with limited rights gets to see
tests/check-release.sh         # no test: whether the version in plugin.json has its files on GitHub
```

Most end-to-end scripts start two or three daemons on one machine and need network access, because the daemons find each other through iroh's public servers. They use no tokens: `tests/fake-claude.sh` stands in for Claude and answers from a script. Its switches (`FAKE_STUBBORN`, `FAKE_ASK`, `FAKE_SPLIT`, `FAKE_LIMIT`, `FAKE_COMMAND`, `FAKE_DELAY`) are described at the top of the file. `tests/fake-acp.py` does the same for an agent that speaks the Agent Client Protocol.

To try something by hand without touching your own setup, give each daemon its own directory:

```
AGORA_HOME=/tmp/a target/debug/agora setup --name A
AGORA_HOME=/tmp/b target/debug/agora setup --name B
```

`AGORA_CLAUDE_ARGS="--model haiku"` keeps real sessions cheap while testing. The other environment variables are listed in `ARCHITECTURE.md`, section 2.

The figures in the README, the animation included, are drawn by `python3 docs/img/make_figures.py` (needs matplotlib and Pillow) from the numbers in `docs/measurements`. Change the numbers there and in the script together, and look at the images before committing them. The terminal recording is made by `python3 docs/img/make_demo_gif.py target/release/agora` from a real `agora demo`.

A change to how rooms behave should come with a check in one of the scripts. A claim that something works with real sessions should say so in the pull request, with what was run.

## Releases

The launcher on `main` downloads the version that `plugin.json` names there. So `main` may name a version only once its files are published; until then every new installation ends with a 404. That happened with 0.6.2, for about 50 minutes, because GitHub had no free Mac to build on. The order is therefore:

1. **Branch.** `release/X.Y.Z` from `main`, with the version in `Cargo.toml`, `Cargo.lock`, `.claude-plugin/plugin.json` and the README, and with the section of that version in `CHANGELOG.md`.
2. **CI.** Push the branch and open a pull request. Wait until CI is green on its last commit. Run `tests/real-rights.sh` once by hand: CI has no real session.
3. **Tag the branch,** not `main`: `git tag vX.Y.Z release/X.Y.Z && git push origin vX.Y.Z`. The tag starts `release.yml`, which runs the tests again, builds the seven binaries and publishes them.
4. **Wait for the release and check it.** On the branch, `tests/check-release.sh` has to say that the version is published with all 7 files, and `AGORA_HOME="$(mktemp -d)" bin/agora --version` has to download it and print the version. If a job found no free machine, `gh run rerun <run> --failed` starts it again; `main` still names the last version, so there is no hurry.
5. **Only then move `main`,** by fast-forward: `git push origin release/X.Y.Z:main`. Git refuses this if `main` has moved meanwhile, so merge nothing else in between. If something was, merge the branch into `main` instead. Never force-push.

On `main`, and only there, CI runs `tests/check-release.sh` as the job `released`. If it is red because files are missing, put `main` back to the content of the last published version with a new commit, and go on with step 4.

## Reporting security problems

See [SECURITY.md](SECURITY.md).

## License

By contributing you agree that your contribution is licensed under the [MIT License](LICENSE).
