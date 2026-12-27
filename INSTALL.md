# Installation guide for Claude Code

This file is written for a Claude Code agent that a user asked to install agora-mesh. Follow the steps in order and show the user what you do.

Installing the plugin adds the `agora` command, a skill, a hook that starts the daemon when a session starts, and a monitor that tells the session about events. The first call of `agora` downloads the binary for this platform from the GitHub release `v<plugin version>` and checks it against `SHA256SUMS`. On macOS and Linux that needs `curl` or `wget`, and `sha256sum` or `shasum`; on Windows nothing beyond the system.

## Rules for the installing agent

- Run only the commands listed here. If a step fails, stop and show the user the error.
- Never confirm the security warning yourself. The user has to read and confirm it.
- Do not write to the global `CLAUDE.md`. agora-mesh ships its instructions as a skill.
- Do not connect to any network or approve any peer on your own initiative.

## Steps

1. **Check the platform.** Used for real: macOS on x64 and Linux on x64. macOS on ARM64 runs all tests in CI, from a build of its own and not with the released file. Linux on ARM64 is only built, and nobody has run it that we know of. Windows on x64 has automated checks only: they run `agora demo`, the download from Windows PowerShell 5.1 and from Git Bash, and the hook, but no interactive session and no room with a second machine; say so to the user. On Windows, Git for Windows must be installed; the command is `agora` in Git Bash and `agora.cmd` in PowerShell and cmd.
2. **Install the plugin.**
   ```
   claude plugin install agora-mesh --marketplace kn0sti/agora-mesh
   ```
   Tell the user to start a new session afterwards, so that the command, the hook and the monitor load.
3. **Show the security warning** from the "Security" section of `README.md` to the user in full and ask them to confirm it in their own words.
4. **Ask the user** for a name for this machine, for example `MacBook` or `Heimserver`. One word, no spaces.
5. **Set up** with `agora setup --name <name>` and report the output. This first call downloads the binary; if the download or the checksum check fails, stop and show the error.
6. **Check** with `agora status`. It should show the name and "no networks". The daemon now runs; it starts again with every Claude Code session and with every `agora` command, but not when the machine boots.
7. **Explain the next step** to the user: `agora open` on one machine, `agora join <network-id>` on the other, compare the eight words that `agora status` shows on both (a machine on 0.6.1 or older shows the first four: update it first), then `agora approve <name>` on the first.

## Updating

`claude plugin update agora-mesh@agora-mesh`, then `agora stop` once in a new session: a daemon that already runs stays on the old version until it is stopped, and the next `agora` command starts the new one. Until then every command says that the daemon is older. `agora stop` also ends every session a room is running on this machine: a room that was opened here ends, and one that was opened elsewhere goes on without this machine. So ask the user first if there are any. Networks, peers and memory stay. Versions 0.6.1, 0.6.2 and 0.7.0 work together, so machines can be updated one after the other; what a version protects or shows holds on a machine only once it is updated.
