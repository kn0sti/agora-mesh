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
- For agents other than Claude Code, `read` and `talk` are as strict as that agent's own read-only mode.
- Room messages are not signed: a joiner takes the opener's word for what the others said.
- A member with full rights can remove others from the network. What you revoke or limit on your own machine holds there.
- An approved peer can fill the shared memory or keep your machine busy.
- Another user of your machine can make an `agora` command wait.

[ARCHITECTURE.md](ARCHITECTURE.md) names more limits, in the sections on the protocol and on what is not built. If you are not sure on which side something falls, report it privately.
