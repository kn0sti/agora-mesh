# Security

**A connected peer can make your machine run commands.** Room sessions are started with full rights by default, because agents that cannot read or change anything cannot work together. This applies to the person on the other machine and to anything that person's agent has read, such as a prepared web page. In a test run a session looked into the user's `~/.ssh/config` on its own, to answer a question about a host.

Connect only machines and people you trust with a shell on your computer. Connections are permanent until you revoke the peer.

| | |
|---|---|
| `agora trust <name> --rights read` | this peer's sessions here may only read |
| `agora trust <name> --rights talk` | this peer's sessions here get no tools |
| `agora trust <name> --work ask` | a work package from a room this peer opened, or a task it delegates, waits for your `agora go` before a session starts on it; its questions and discussions only read |
| `agora discuss … --approve` | a room you open waits for your go once the peers agreed on a split |
| `agora revoke <name>` | remove a peer; it stays out until you approve it again on this machine. The other members take that over, except those that give this machine limited rights: revoke it there as well |
| `agora panic` | stop every room on this machine, its sessions, and what they started, [as far as it is found](#what-agora-panic-can-miss); the sessions of the other machines in a room you opened here stop too |

**A go before the work.** By default a room that agreed on a split starts working at once, and a package that lands on your machine is built on arrival. Two switches put a human in between: `agora discuss --approve` on the machine that opens a room, and `agora trust <name> --work ask` on a machine that receives work from that peer. Until the go, no session changes anything on the machine with the switch: those it starts for that room or that peer only read. The daemon does one thing before: it fetches the branch of a package that another peer had begun, so that you see its state. `agora rooms <room>` shows what you decide about, with all that the session will be told, and the command that starts it: `agora go <room> <code>`. The code belongs to exactly that. If something else waits by then, or you leave the code out, nothing starts, and you see what waits. A task that its sender no longer waits for is gone.

`--approve` does not limit the other machines. They are told to wait, and get no package before your go, but a session there with full rights could start early, on its own machine. What holds a machine back for certain is its own `agora trust <name> --work ask` or `--rights read`.

**Before you accept an invitation**, look at it with `agora rooms`: it shows who sent it, whether it is a room, a question or a task, and the text. If its sender withdraws it, nothing else can come under the same room id as long as the daemon runs; `agora accept` shows once more what you accepted. It is accepted with the rights the peer has at that moment, so `agora trust <name> --rights read` before `agora accept` counts.

**What a session knows from the start.** Claude Code loads some files by itself when a session begins, such as your global `CLAUDE.md`. On Anthropic's service every session knows them, also one with the right `talk`, and can tell a peer about them. Keep out of them what your peers should not learn.

**Some text reaches you before you accept anything.** The plugin shows events to the Claude Code session you work in: join requests, invitations, work that waits, important memory entries. From a peer with full rights they hold a short extract of its text, which your session reads. With `agora trust <name> --rights read` that text is left out.

**Limits hold for a peer, not for a name.** A peer with limited rights cannot add a second identity that has more, take others out of your network, or go by the name of another one. A peer that somebody else in the network approved starts with the lowest rights you have given any member there, also one that has left or that you revoked; `agora events` tells you when that happens, and `agora trust` changes it.

**A lost machine** has to be revoked on every machine where the one you revoke it on has limited rights. Such a machine writes an event when a limited peer no longer has somebody as a member, and changes nothing by itself. `agora status` on each machine shows who is a member there.

**When you approve a machine**, compare all eight words. Machines on 0.6.1 or older show the first four only, and four are too few to rule out somebody between the two machines: update them first, and run `agora stop` on them once. `agora approve <name> --words "<words>"` approves only the request that has these words. The words protect the machine that approves. The one that joins trusts the machine that its network ID names, so get that ID over a channel where nobody else can change it.

Claude Code on Anthropic's service checks what a session does in its `auto` permission mode. Nothing does that on another model or in another agent, so such a peer only reads while a room discusses and gets its tools when the work phase starts. See [other agents and other models](other-agents.md) before you let one work.

**Other users of your machine** cannot read `~/.agora`, which holds the room logs, the shared memory and your key, and cannot give the daemon commands. They can connect to its port on 127.0.0.1 and so make a command wait. On Windows this rests on the permissions of your user folder; agora-mesh sets none itself.

**The public iroh servers** that help machines find each other cannot read what is said. They can see the ID and the IP address of a machine and when it is online, and one that carries the traffic sees which two machines talk and how much. The makers of iroh run them, not this project.

### What `agora panic` can miss

A session ends with everything it started, also at the normal end of a room. Some of it cannot be found, so look for it yourself if it matters:

- **On a Mac,** a command that was left in the background when its shell ended.
- **On Linux,** what runs in a terminal of its own that is not the agent's, such as a window in `tmux`, because it may be yours. And what was started without the environment of the session.
- **On Windows,** all of it ends, unless the system refuses to group the processes. `daemon.log` says so then.

A machine with an earlier version finds less: 0.7.0 ends only the agent itself on Windows, and on no system what was left in the background; 0.6.2 and older do not even end a command that is running. Before 0.8.0 `agora panic` stops only the machine it is run on.

**Reporting a problem:** privately, not in a public issue. [SECURITY.md](../SECURITY.md) says how, and what counts as a vulnerability.

[Back to the README](../README.md)
