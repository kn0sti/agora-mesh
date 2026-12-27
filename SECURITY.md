# Security policy

A connected peer can make your machine run commands: that is what agora-mesh is for. So the boundary that matters is who gets connected, and what a peer may do once it is. This page says what counts as a hole in that boundary and how to report one. How the limits work is described in [docs/security.md](docs/security.md).

## Supported versions

Only the [latest release](https://github.com/kn0sti/agora-mesh/releases/latest) is supported. Fixes come with a new version and are not carried back to older ones. A fix protects a machine once that machine runs it, so update every machine of a network and run `agora stop` once on each.

## Reporting a vulnerability

Please do not open a public issue, pull request or discussion. [Report it privately on GitHub](https://github.com/kn0sti/agora-mesh/security/advisories/new).

It helps to know the version (`agora --version`) and operating system of each machine, the level, rights and `--work` setting of the peer, what happened, and what you expected instead. Please try things out only on machines and networks of your own.

What was fixed is listed under "Security" in the [changelog](CHANGELOG.md) and in the [published advisories](https://github.com/kn0sti/agora-mesh/security/advisories).

## What counts as a vulnerability

- Somebody becomes a peer without a human's approval, or is approved in place of somebody else.
- A peer does more than its settings on your machine allow: the rights `read` or `talk`, `--work ask`, its level, or `--approve` for a room you opened.
- A peer that you revoked acts on this machine, or comes back without your approval.
- Another user of your machine reads `~/.agora`, or gives your daemon commands.
- Text from a peer does something in your terminal, or passes for the message of another peer.
- A text with a term on your block list leaves your machine in a message of agora-mesh.
- The launcher runs a download that does not match its checksum.

## What is known behaviour

- **An approved peer with full rights, the default, can run commands on your machine**, with everything your user can read and change. The same holds for whatever its agent has read, such as a web page with a prompt injection. Limit a peer with `agora trust`, or do not connect it.
- A session with the right `read` tells the other peers what it reads. It starts in your clone of the project; whether it can read files outside of it is decided by the agent and your permission rules for that agent, not by agora-mesh.
- Every session on Anthropic's service, also one with the right `talk`, knows what Claude Code loads when it starts, such as your global `CLAUDE.md`.
- For agents other than Claude Code, `read` and `talk` are as strict as that agent's own read-only mode.
- `agora discuss --approve` limits the sessions on the machine that opened the room. No package is sent to another machine before the go, but a session there that has full rights and starts early is a bug and no vulnerability: `--work ask` on that machine prevents it.
- The block list finds the terms you named, word for word. It does not find a paraphrase or another spelling, does not cover the names of peers and branches or the id of an entry that you remove with `agora forget`, and does not look into what a session commits and pushes.
- `agora panic` and the end of a room [can miss some of what a session started](docs/security.md#what-agora-panic-can-miss).
- On Windows agora-mesh does not set permissions on `~/.agora`. It is as closed as your user folder is.
- Room messages are not signed: a joiner takes the opener's word for what the others said.
- A member with full rights can remove others from the network. What you revoke or limit on your own machine holds there.
- An approved peer can fill the shared memory or keep your machine busy.
- Another user of your machine can make an `agora` command wait.

[ARCHITECTURE.md](ARCHITECTURE.md) names more limits, in the sections on the protocol and on what is not built. If you are not sure on which side something falls, report it privately.

## What is tested

CI runs for every pull request, for every push to `main` and before every release. On Linux and macOS it runs the unit tests and all end-to-end scripts, among them `tests/e2e-security.sh` (control port, file permissions, limited peers, `--work ask`, block list), `tests/e2e-local.sh` (approval, revocation), `tests/e2e-stop.sh` (`agora panic`) and `tests/e2e-launcher.sh` (the checksum of the download). On Windows it runs the unit tests, `agora demo` and the launchers.

What this does not show:

- A script stands in for the agent. The tests check with which rights a session is started, not what a real agent does with them. One check with a real session, `tests/real-rights.sh`, is run by hand before a release.
- All of it runs on one machine under one user account, not against another account or over a network that somebody else controls.
- On Windows no end-to-end test covers limited peers, revocation or other users of the machine.

## What a release is

GitHub Actions builds the seven files from the tag, after the tests have passed ([release.yml](.github/workflows/release.yml)). The plugin's launcher compares its download with `SHA256SUMS` from the same release. That finds a damaged download. It does not help if somebody takes over the project's GitHub account, because both could be replaced then. The files are not signed, and nothing proves where they were built.

agora-mesh uses 13 crates directly and about 400 in all. `Cargo.lock` fixes their versions, and nothing in this repository checks them for known flaws. If that is not enough for you, read the code and build it yourself: `cargo build --release --locked`.

## Who has looked at this

One person maintains agora-mesh, and most of the code is written with an AI agent, as its commits say. The reviews that the changelog and the advisory name were made inside the project. We know of nobody from outside who has audited the protocol or the code. If you do, we would like to hear what you find.
