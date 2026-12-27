# Architecture

This document describes agora-mesh as it is built. What is planned but missing is collected in [section 12](#12-not-built), so that nothing above it describes something that does not exist.

## 1. Goals and constraints

1. **Symmetric peers.** No master, no worker. Any peer may open a room, criticise, ask, or take work.
2. **No VPN, no cloud account, no port forwarding.** NAT traversal is part of the tool.
3. **Independent of the Claude account.** Each peer uses its own local `claude`. Peers may be on the same account or on different ones.
4. **No MCP.** Agents use the `agora` command through the shell. Nothing adds tool schemas to the context.
5. **Token protection.** Free discussion between agents is bounded by the daemon, not by the model's goodwill.
6. **Agent-first installation.** A user tells Claude Code to install the repository; `INSTALL.md` guides it.
7. **Runs wherever Claude Code runs.** That is the aim. Used for real so far: macOS 13 on x64 and Linux on x64. CI also runs the tests on macOS on ARM64, and a part of them on Windows.

## 2. Components

| Component | Role |
|---|---|
| `agora` daemon | One per machine. Holds the identity key, the links to peers, the rooms and the shared memory. Starts and feeds room sessions. |
| `agora` command | Thin client. It talks to the local daemon over TCP on 127.0.0.1 and starts the daemon if it is not running. |
| Room session | An agent process the daemon starts for one room: Claude Code in its headless mode, or an agent that speaks the Agent Client Protocol (section 5, "Harness profiles"). |
| Plugin | The Claude Code plugin in this repository: a launcher for the command, a skill, a hook and a monitor (section 10). |

One Rust binary is both daemon and command. Source: `src/main.rs` (command), `daemon.rs` (links, control socket, commands), `room.rs` (rooms), `session.rs` (sessions, for both kinds of program), `harness.rs` (profiles and presets), `proto.rs` (messages), `memory.rs` (shared memory), `project.rs` (git remotes), `state.rs` (persistent state).

**Command and daemon.** Every user of a machine can connect to the daemon's port, and can listen on it when the daemon is gone. So each connection begins with both sides showing that they know the token in `daemon.json`, which only the user can read: each sends a random number and gets it back in a keyed hash. The token itself is not sent, and a command that finds another program on the port tells it nothing and starts its own daemon. Commands and daemons before 0.6.2 send the token instead. The daemon still takes that from such a command, and a command does it for such a daemon only while the process named in `daemon.json` runs. That file also names the daemon's version: a command that is newer says so on every call, because the rules of the older daemon hold until `agora stop`, and it leaves `agora approve --words` to no daemon that would not compare the words. At most 32 connections can be open that have not shown who they are, for ten seconds each. Another user can therefore make a command wait, and nothing more.

A data directory has one daemon. Commands that are called at the same time while none runs each start one; the daemon that gets the lock on `daemon.lock` stays, and the others end as soon as it answers. The system gives the lock back when a daemon ends in whatever way. One that starts while another is still taking leave of its rooms waits for it, for ten seconds at most. Up to version 0.6.2 there was no lock, and `agora stop` and `agora panic` reached only the daemon that had written `daemon.json` last.

### Files

Everything lives under `~/.agora/` (`AGORA_HOME` names another directory, which also lets several daemons run on one machine). The daemon closes this directory to other users when it starts (mode 0700), and new files in it are readable by the user only. The copies in an Obsidian vault have the permissions the vault gives them.

| Path | Content |
|---|---|
| `state.json` | peer name, secret key, networks and their peers, former peers and their settings, registered projects, block list, settings |
| `daemon.json`, `daemon.lock`, `daemon.log` | port, token and version of the running daemon; the lock it holds; its log |
| `harness.toml` | this machine's harness profiles and which one is the default (section 5) |
| `events.log` | one line per event (section 8) |
| `rooms/<id>/` | `log.md`, `result.md`, `closing.md`, `stats.json`, `timeline.tsv`, `members` of one room; removed 30 days after the last change |
| `shared/<network>/` | the shared memory of a network (section 8) |
| `bin/<version>/agora` | the binary the plugin's launcher downloaded |

### Environment

| Variable | Effect |
|---|---|
| `AGORA_HOME` | data directory |
| `AGORA_CLAUDE` | the `claude` executable to start for sessions |
| `AGORA_CLAUDE_ARGS` | further arguments for every session, for example `--model sonnet` |
| `AGORA_HARNESS` | the harness profile sessions run on, instead of the default in `harness.toml` |
| `AGORA_ACP_TRACE` | a file that receives every message exchanged with an agent over the Agent Client Protocol, for debugging |
| `AGORA_PERMISSION_MODE` | permission mode of sessions with full rights; default `auto` |
| `AGORA_LIMIT_AT` | utilization from which a peer counts as limited; default `0.97` |
| `AGORA_PROGRESS_EVERY` | seconds between two looks for new commits while a session works on a package (section 6, "Progress"); default `30`, `0` for none |
| `AGORA_BIN`, `AGORA_RELEASE_BASE` | launcher only: use this binary, or download from this base URL |

The daemon reads these when it starts; a session inherits the daemon's environment. `AGORA_SESSION_ID` is not a setting: on Linux and macOS the daemon gives every session its own (section 4, `agora panic`).

## 3. Transport

**Decision: iroh 1.x.**

| | iroh | libp2p | Hyperswarm |
|---|---|---|---|
| Language | Rust | Go, Rust, JS | JavaScript only |
| Addressing | public key | peer ID plus DHT | topic in a DHT |
| If the direct connection fails | relay fallback, always connects | relay only coordinates; measured about 70 % success, about 40 % behind symmetric NAT | fallback not confirmed |
| Effort | low | high | low, needs Node |

The public key is the peer identity the handshake needs anyway, and the relay fallback is what makes "works everywhere" achievable. NAT traversal always needs a meeting point: agora-mesh uses iroh's public relays and address lookup (no account; traffic is end-to-end encrypted).

How it is used:

- One QUIC connection per pair of peers, with one bidirectional stream. Every message is a CBOR value with a four-byte length prefix, at most 1 MiB, and at most 16 KiB from a peer that is not approved.
- Of two peers that know each other, the one with the smaller ID dials. A peer that is joining dials the peer whose network ID it was given.
- Each side sends a heartbeat every 15 s and drops a link that has been silent for 45 s, or on which a message could not be written for two minutes. Missing links are dialled again every 10 s.
- A peer that connects has 20 s for the handshake and its `PEER_HELLO`. 256 peers can be at that point at once. `agora status` says how many connections and join requests found no place.
- `agora status` and `agora peers` show whether a peer is reached directly or through a relay, and the round-trip time.

Between a Mac and a Linux machine in one local network the link was direct with 11 to 21 ms round trip. Traversal of a real NAT between two networks has not been tested.

## 4. Network, identity, trust

- `agora setup --name <name>` creates an Ed25519 key pair. The public key is the peer ID.
- `agora open` creates a network and prints a network ID: the network's name, a secret, and the opener's peer ID.
- `agora join <network-id>` dials the opener and sends `PEER_HELLO` with a proof that it knows the secret, bound to its own peer ID. The opener keeps the request pending.
- Both machines show the same eight words, derived from the two peer IDs. The humans compare them, then one runs `agora approve <name>`. A leaked network ID alone is therefore not enough to get in. `agora reject <name>` refuses.
- The first four words are the ones that versions before 0.6.2 show. They hold 24 bits, which somebody between the two machines who tries many keys can match; all eight hold 88. Compare all of them, and update a machine that shows only four first.
- A name shown for a join request stays with the peer that used it, also when that peer disconnects; another one that wants the name gets it with the start of its ID. `agora approve <name> --words "<words>"` approves the request only if it has these words. 32 requests can wait at once.
- The approving peer sends the member list; every member learns of the new one, and the members connect to each other.
- A network is permanent. `agora revoke <name>` removes a peer from every network it shares with this machine: it is told, drops the network, and has to be approved again to return. Rooms that peer opened on this machine are stopped, and its invitations are gone.
- A machine that is taken out of a network closes its links to the members it shares no other network with, so that it can ask to join again at once.

### The member list

The list carries a version that goes up with every approval and revocation. When two members connect, the list with the higher version replaces the other, so a peer that was away learns of members that joined or left. Two different lists with the same version come from changes made at the same time; the peer with the smaller ID puts them together and sends the result to everyone. A network has at most 500 members. `src/members.rs` holds these rules.

The version is a number another machine sends, so it only counts within bounds. The list of a peer with limited rights never moves ours; the next change made here counts past it, by 1000 at most, and that is all. A list from a member with full rights is used however far it has counted, because the member may be an honest one whose version somebody else has pushed up, and a list that was refused could be the one with a revocation. It moves our version by 2^24 at most, so nobody can use up the numbers. An event tells of a list that counts further than these bounds.

Any member can approve and revoke, and its list is taken over by the others. Some things are decided on each machine and no list changes them:

- **A revocation.** A peer that was revoked on this machine stays out until this machine approves it again, in every network. If another member still has it, or has approved it again, this machine sends its own list to everyone, and there it is gone as well. `agora approve <name>` on the machine that revoked it lifts the revocation, also when the peer joined through another member. A machine that was taken out of a network and joins it again keeps its revocations, except the one of the peer it joins through; `agora join` names those that stay out.
- **Names.** A peer keeps the name this machine knows it by. A new one whose name is taken, or is this machine's, gets it with the start of its ID, so a name in a command means one peer. That is decided when the peer becomes a member: if somebody else has got the name since it asked, `agora approve` says which one it has now.
- **Limits.** Level, rights and `--work` are never sent and never taken from a list. They belong to the peer, so they are the same in every network it shares with this machine. A peer that left and returns has the rights and `--work` it had, or lower ones if somebody here has lower ones by now, and starts at level 1. If it has to be approved again on this machine, it gets what it had too: `agora approve <name>` gives other rights only with `--rights`, leaves `--work ask` as it was, and says so.
- **What a limited peer may change.** The list of a peer with the rights `read` or `talk` here adds members, up to 50 in the network, and takes nobody out. If it no longer has this machine, only the link to that peer ends. If it no longer has another member, it may have revoked it: that changes nothing here, an event tells a human once, and `agora revoke` on this machine does it here as well.

`agora events` tells which peer's list added or removed whom.

**What a peer may do before it is approved:** ask to join, nothing else. Member lists, room messages and memory entries are processed only on a link that belongs to an approved member of that network.

**What comes from a peer is checked before it is used.** An invitation is for a room, a question or a task; one for anything else is declined, because nothing could be said about what it may do. A network ID is handed over by someone else: the network's name in it must be plain hex before it is stored or becomes a directory name. Room ids must be alphanumeric. A peer's name for itself is reduced to letters, digits, `-`, `_` and `.`. The branch of a package must be one of the room, `agora/<room>/<name>`, before git is run with it; a package with another one is reported as blocked. No other string from a peer reaches a git argument, and none a shell.

**What comes from a peer is shown as what it is.** Control characters and characters nobody sees are taken out of every text before a terminal, a file or a session gets it. A line in a message that looks like the head of another message gets `| ` in front (section 5, "Sessions"), also when a character that leaves no mark on the screen is in it. Such characters stay in the text where scripts and emoji need them, and count for nothing where text is compared: here and in the block list. Invitations and rooms show a peer under the name this machine knows it by, not the one the invitation gives. A split of the work goes by names, so a joiner's daemon puts the opener's names for the peers into a `SPLIT_WORK` it sends, and its own into one it gets.

### Level and rights

Each machine decides for every peer what that peer may do here, with `agora approve --level --rights` or later `agora trust <name> --level --rights`. A member list received from another peer never changes these. A peer learned from a member list starts at level 1 with the lowest rights that any member of the network has here, or had when it left or was revoked. That is `full` as long as this machine limits nobody. Any of them can have brought it in, and a limited peer could otherwise come back as somebody else.

| Setting | Values | Effect |
|---|---|---|
| level | 1, 2, 3 | from 2 on, this peer's invitations are accepted without `agora accept`; 3 has no further effect yet |
| rights | `full` | its rooms' sessions here run with `--permission-mode auto`: Claude Code's own safety classifier stays active, nothing else is restricted |
| | `read` | sessions get the tools `Read`, `Grep`, `Glob` only |
| | `talk` | sessions get no tools |
| work | `auto`, `ask` | with `ask` (`agora trust <name> --work ask`), a work package from a room this peer opened waits here for `agora go`, and so does a task it delegates; its questions and discussions only read. `auto` is the default |

Claude Code reads a file that a message names with `@` by itself and puts its content before the model, without a tool and without asking for a permission. For every session that is not started with full rights this is turned off (`CLAUDE_CODE_DISABLE_ATTACHMENTS`): `read`, `talk`, a lean room, and a discussion that only reads. A Claude Code that does not know this setting would go on doing it; 2.1.358 follows it, and `tests/real-rights.sh` checks that with a real session.

Rights count from the next session on. An invitation that waited is accepted with the rights of that moment, and a package gets a session with the rights of the moment it starts, also if an earlier package of the room had one with other rights: that one ends then. A session that is running keeps the ones it was started with; `agora panic` stops it.

**A peer with full rights can make this machine run commands.** That is the purpose of the tool and its main risk. The warning is shown by `agora open` and `agora join`.

`agora panic` stops all rooms on this machine, also in the middle of a turn. A session is ended with everything it started. A session that ends with its room is ended in the same way, with what it left running. How the daemon finds all of that depends on the system:

- **Linux and macOS.** Claude Code gives each command a process group of its own, so the daemon goes from parent to child, stops every process it finds so that none can start another, and then kills them all, with their groups, the last one found first. On a Mac the processes come from `ps`, which has two seconds each time; without its answer only the session's own group is killed.
- **Linux, what a command left running.** When a shell ends, what it started in the background belongs to another parent. So every session gets a random ID of its own in `AGORA_SESSION_ID`, which all that it starts inherits, and the daemon also ends each process of this user that was started with exactly this ID. That includes what was meant to go on, with `nohup` for example. What has a terminal of its own by then, and what is above it, is left alone: a human may be at work there, for example in a window of a `tmux` server that a session was the first to start, and that window has the ID too. A terminal in which one of the processes runs that the daemon finds from parent to child is the agent's own, for example of a shell that it keeps, and protects nothing. So a command that a session itself runs in `tmux` goes on. What a human starts from such a window and what then has neither a terminal nor that parent, such as a server in the background, is ended. What was started without the variable, does not show its environment (`ssh-agent`), or has written over it, as some programs do to change their title, is not found.
- **macOS, what a command left running,** is not found. This is a known limit: there is no `/proc` to read the ID from.
- **Windows.** The daemon puts the agent's process into a job object as soon as it is started. What the agent has started before that, in a very short time, stays outside, and nothing says so. What is in the job cannot leave it, and the system ends all of it with the session, and also when the daemon dies. If the system refuses the job, only the agent's own process is ended, and `daemon.log` says so when the session starts.

A daemon that a session starts, for another data directory, is not the session's on Linux and macOS: it is started without the ID and in a process group of its own, and goes on once the command that started it has ended. On Windows it is in the job and ends with the session.

A room that was opened here is over on the other machines too. `ROOM_CLOSE` has a field that says it was `agora panic` (`panic`), and a daemon that gets this from the peer that opened the room ends its own sessions of that room at once and in the same way, because nobody follows any more what they do. If one of them was building a package, that machine writes into the room's `log.md` and `result.md` why it ended and what git says about the branch (section 6, "Reports are checked"). It changes and deletes nothing in the clone. A package that waits there for a go is withdrawn. A machine with 0.7.0 or earlier does not know the field and finishes the package first; so does one that has no link to this machine at that moment. A question or a task that was sent from here is no room: a session that has begun with it goes on to the end.

`agora stop` stops the daemon through its control socket, and with it every session in the same way. Before it ends, the daemon takes leave of its rooms, for three seconds at most: a room opened here is closed on the other machines too (a package that is being built there is finished first, section 6, "Progress"), and from a room joined here this machine drops out (section 6, "Lost peers"). A logout and a `kill` do the same.

## 5. Rooms

A room is one topic and a set of peers. The peer that opens it is the opener; its daemon numbers the messages and names the next speaker. That is ordering, not authority: after the briefing every peer takes equal turns.

Every participating machine keeps the room's log under `rooms/<id>/log.md`.

### Lifecycle

1. **Invite.** `agora discuss "<topic>" [--with a,b]` sends `ROOM_INVITE` to the named peers, or to all that are online. A machine takes part in at most two rooms at once; a task that waits for a human's go is none yet. The opener repeats the invitation every 10 s until a peer has joined, and gives up after 120 s.
2. **Briefing.** The opener's session writes a briefing (`BRIEF`). Each joiner answers once with what it knows and what it lacks (`KNOWN_MISSING`). The opener fills the gaps (`ANSWER`). None of this counts against the budget.
3. **Discussion.** The joiners speak in the order they were invited, then the opener, and so on. The next speaker is always the next peer after the last speaker that still has turns. Default budget: 6 turns per peer (`--turns`).

   *The critic.* The first peer that answers a `PROPOSAL` or a `SPLIT_WORK` of another peer is told that it is this proposal's critic: before it agrees it looks for the weakest point (an interface the packages do not agree on, work that overlaps or is missing, an assumption nobody checked, a result that cannot be verified) and answers `CRITIQUE` with it, or `CONSENSUS` with one line on what it checked, or `SPLIT_WORK` if the room is asked to do work and the proposal divides none. Each machine works this out from the messages it has, so nothing is added to the protocol and no turn is added to a room. A room has one such round: once any peer has sent a `CRITIQUE`, a revised proposal is answered as usual. With a critic for every proposal, a real room of three peers spent its whole budget on objections and never started the work. This is an instruction to a model, not a check: the daemon does not judge whether the critic looked.
4. **Close.** The room closes
   - when every peer still taking part answered `CONSENSUS` to the proposal that stands: consensus. The author of that proposal has agreed by making it and need not say so, unless it has objected to it or withdrawn it since, or a human spoke while it was written; without a proposal everyone has to. At least one peer must have said `CONSENSUS`. A new proposal makes every earlier answer stale: a `CONSENSUS` or a `PASS` was given to what stood before;
   - when the same holds with `PASS` counted too: nothing left to add;
   - when only one peer has turns left: turn budget used up;
   - when all sessions together have used more tokens than the token budget (default 5,000,000, `--tokens`; input tokens count in full, cache reads included);
   - when fewer than two peers remain.

   *The last call.* The work phase needs a `SPLIT_WORK` that everybody agrees to. In real rooms the peers agreed on who does what and then each waited for the work phase to begin, until the room closed with nothing built. So if a room is about to close with a consensus, with nothing left to add or because the turns are used up, and no split was agreed, the opener's session is asked for a `SPLIT_WORK` in the same turn in which it would write the result. It answers with one if the topic asks for work and it is clear who does what, and with the result in every other case, so this costs no turn of its own. Work starts on this answer, so it is not guessed: only `SPLIT_WORK` at its very beginning counts. If it is further down, where a result can quote a split too, or if no line names a peer, the session is told so and asked once more. An overview that was put together without a model is never read as an answer. The split is put to the others like any other: each peer gets up to two more turns to object and to agree. If they do not agree on it, a plan that the room had agreed on before is still the result, and the last line says so. There is no last call once the token budget is used up. It happens once in a room, or again if a human said something while the session wrote its answer: then a split in it does not count, and the discussion goes on with that message.
5. **Result.** The opener's session writes the result for the human: the agreed result after a consensus, otherwise an overview of what is agreed, disputed, and left to the human. `agora discuss` prints it, and below it a line with what the room cost: the tokens of this machine's session and of all peers, and how many of them were read from the cache. A peer whose version or harness does not report that is counted without it, and the line then says `at least`. After a consensus without a split that line says `no work phase`, because nothing was built. Every machine keeps the result as `result.md`. A room that ends on a machine without one, because this machine left it, gets a line there that says why; the rooms of a daemon that was killed get it when the next one starts. `agora watch` ends with that file, and `agora wait` prints it.

A contribution starts with its kind on the first line; a remark in brackets or after a dash may follow it there, as in `SPLIT_WORK (revised)`. A `CONSENSUS` whose remark holds a condition or takes something back, as in `CONSENSUS (once the tests are mine)`, counts as a `CRITIQUE`; the daemon goes by words such as `not`, `if` and `but`, and rather asks once too often. A session may send `PROPOSAL`, `CRITIQUE`, `QUESTION`, `ANSWER`, `SPLIT_WORK`, `PASS`, `CONSENSUS` or `NEED_HUMAN`. Some models begin with a sentence of their own: then the first later line counts that holds a kind in capital letters and nothing else. Anything else counts as a proposal.

### Humans

- `agora watch <room>` follows a room; `agora rooms` lists rooms and open invitations.
- `agora say <room> "<text>"` adds a message as a human, on any participating machine. It does not change whose turn it is. While a split stands, an agreement does not count if a human spoke during the turn it comes from, nor do the earlier ones: each peer that agreed answers again, so work starts only when all of them have heard the human. `--turns N` grants every peer N more turns.
- `NEED_HUMAN` pauses the room. `agora discuss` returns with the question. After `agora say` the room goes on, and `agora wait <room>` returns the result. Without an answer the room closes with the overview after one hour.

`agora rooms` lists invitations with the peer, the kind (a room, a question or a task) and the text. `agora rooms <room>` shows all of a long one, and all that a session will be told with a package that waits. At most 8 invitations of one peer wait at a time.

### Rooms that change while they run

**Joining late.** `agora invite <room> <peer>` brings a peer into a running room. Its invitation carries what was said so far (everything if short, otherwise the briefing and the last six messages) and the number of the last message, so it receives only what follows. It speaks before the opener from then on.

**Lean rooms.** `agora discuss --lean` starts the discussion sessions without tools, which cuts the fixed context per turn from about 24,000 to about 3,700 tokens. The agents then cannot look anything up while they discuss. For the work phase each peer starts a second session with tools and gives it the agreed plan.

**Two sessions without `--lean`.** A peer whose harness nothing checks does the same on its own: it discusses with reading rights and works in a second session. That is every harness except Claude Code on Anthropic's service, where the `auto` mode checks actions. The reason is a measured one: models on other services, given tools and no check, did not wait for the work phase and pushed to `main` during the discussion ([measurement](docs/measurements/2026-11-claude-code-on-another-service.md), part 3). A question or a task (`agora ask`, `agora delegate`) is not a discussion and keeps the rights the peer granted.

**Lost links.** Every message of a room has a number, and every contribution of a joiner has a counter. A joiner that sees a gap, or whose link comes back, asks the opener to send again from the number it lacks (`RESEND`) and repeats its last contribution that was not confirmed. The opener ignores a contribution it has already used.

**Lost peers.** A peer that leaves, is revoked, does not answer within 15 minutes, or whose daemon ends drops out of the room. A daemon that is stopped says so itself; of one that was killed the opener hears when the link is back and it asks with `ROOM_PING`. The others go on; a running package of that peer goes to someone else. After `agora panic` on the machine that works on it, a package is reported as blocked instead: a human stopped it, so nobody else goes on with it. A session that does not finish a turn in time (15 minutes in the discussion, 60 for a package) is killed, because its late answer would be taken for the answer to the next message.

**Rooms that are gone.** A message for a room a daemon does not have is answered: a join or a contribution with `ROOM_CLOSE`, so that nobody waits for a room that has ended. An invitation that was never accepted is withdrawn when its room closes. Its room id then never stands for another invitation, nor does that of one that was declined or ended by `agora panic`: a human who has read it could otherwise accept something else under the same id. The daemon remembers these ids for as long as it runs, 10,000 for each peer, and declines what comes with them again. `agora accept` prints all of what it has accepted.

**Restarted opener.** A room does not survive a restart of the opener's daemon. The joiners are told when it is stopped, or, if it was killed, when they reach it again, so nobody waits. A joiner gives a room up after three hours without the opener.

### Sessions

The daemon starts a session as a child process and keeps it for the room:

```
claude -p --input-format stream-json --output-format stream-json --verbose \
       --strict-mcp-config --append-system-prompt "<rules of the room>" <rights>
```

Messages from peers are written to its standard input as user messages: one line per message, such as `[#7 Heimserver · CRITIQUE · 2 left]`, followed by the text. The text of the answer is the contribution, so talking costs no tool call. The head is put together by the daemon that starts the session; a line in a peer's text that looks like one is shown with `| ` in front, and the rules of the room say so. This keeps one peer from speaking in another's name. The opener is an exception: it passes everyone's messages on, and they are not signed (section 12).

- **No connectors.** `--strict-mcp-config` is what keeps a session affordable. A default headless session on the test machine read 195,258 input tokens per turn, a room session 23,994 (section 11).
- **Project.** A room is about the git repository `agora discuss` was called in (`--project <path>` names another, `--project none` none). The invitation carries its remote as `host/owner/repo`. Each machine starts the session in its own clone of that project: `agora project add|list|remove` registers clones, and the opener's is registered by itself. Without a clone the session runs in the room directory and is told that it cannot see the project's files. Git is asked about the clones apart from everything else the daemon does, for 20 seconds each at most. If it could not read one, for example because its drive does not answer, and none of the others matches, the session is told that it is not known whether there is a clone, and the room's log on that machine says so. A command that is called in a repository git cannot read is refused instead of leaving the project out without a word; `--project none` leaves it out.
- **The command.** The directory of the `agora` binary is put on the session's path, so an agent can use the shared memory and the other commands itself.
- **Model.** `--model <name>` on `agora discuss`, `ask` and `delegate` travels in the invitation, and every session of that room is started with it. Without it each machine uses its own default. A name from a peer must look like a model name before it becomes an argument of `claude`. `stats.json` records the model each session reports.
- **Streaming input** is documented for the Agent SDK only; with the command line it works as of Claude Code 2.1.328 and may change.

### Harness profiles

Which program a session runs in, and which model service that program talks to, is a **profile** on each machine. Profiles live in `harness.toml`; `agora harness add|list|presets|remove|default|test` edit and try them. A session uses the profile named with `--harness` on `agora discuss` (the opener's own session only), else `AGORA_HARNESS`, else the file's default, else `claude`: Claude Code as it is installed. A joiner always uses its own default, because only that machine knows what is installed and logged in there.

```toml
default = "deepseek"

[profile.deepseek]
kind = "claude"
external = true

[profile.deepseek.env]
ANTHROPIC_BASE_URL = "https://api.deepseek.com/anthropic"
ANTHROPIC_AUTH_TOKEN = "file:~/.keys/deepseek"
ANTHROPIC_MODEL = "deepseek-flash[1m]"

[profile.opencode]
kind = "acp"
command = ["opencode", "acp"]
external = true
```

A value `env:NAME`, `file:PATH` or `cmd:COMMAND` in `env` is looked up when a session starts, so the file holds no key; `agora harness add` refuses a key in place of its source. Peers are told a profile's name, kind, model and whether it is external, nothing else.

**Kind `claude`** is the session described above, with the profile's program, environment and permission mode. When the profile names another address (`ANTHROPIC_BASE_URL`), the session is started differently:

- **Bare.** `--bare` keeps Claude Code from loading `CLAUDE.md` files, memory, hooks and plugins, and leaves it three tools: `Bash`, `Edit` and `Read`. Started the usual way, a session sent a `CLAUDE.md` from above the project and its settings to the other service with every request, and a request was ten times the size ([measured](docs/measurements/2026-11-claude-code-on-another-service.md)). `bare = false` in the profile turns this off. With the rights `read` a bare session has `Read` only, because it has no search tools.
- **Never `auto`.** Claude Code cannot run the safety check of the `auto` mode there, and in that mode it sends the user's permission rules, paths and the state of the repository along. The session runs in `default`: it can read and run read-only commands and is refused the rest, so it cannot finish a work package. A profile added with `--permission-mode bypassPermissions` works, unchecked.
- **The shared memory.** `agora memory` and `agora remember` are allowed without asking, so that the session can use what the rules of the room tell it about. No other `agora` command is.
- **Credentials.** `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN` are taken from the profile only. One that the daemon's environment happens to hold is not passed on.
- **Model.** The room's `--model` is not used; it names a Claude model. The room's log notes that the peer keeps its own.

**Kind `acp`** drives an agent over the Agent Client Protocol, version 1: JSON-RPC 2.0, one message per line, on the agent's standard input and output.

1. `initialize` with protocol version 1 and without the client's file-system and terminal capabilities, so the agent uses its own tools. A request for them is answered with "method not found".
2. `session/new` with the working directory and no MCP servers.
3. The profile's `model` is set with `session/set_config_option`, if the agent offers a model option with a value of that name. A mode the profile names for the room's rights (`modes`) is set the same way, or with `session/set_mode`; if that fails, the session does not start.
4. The rules of the room are sent once, in front of the first message.
5. `session/prompt` per turn. The contribution is the text the agent sent after its last tool call in that turn.
6. `session/request_permission` is answered from the rights: refuse for `talk`, allow tools of the kinds `read`, `search` and `think` for `read`, allow for `full`. The option is chosen by its kind, never by its label. An agent that does not ask is not restrained by this: OpenCode ran its tools without a request in a real run. The presets for OpenCode, Qwen Code and Codex therefore name the agent's own read-only mode for `talk` and `read` (step 3); for other agents the two levels are only as strict as the agent asks.
7. An agent that is refused a tool may give up its turn (stop reason `cancelled`); Codex does. It is then told that the tool was refused and asked for its contribution, once.
8. Stopping a turn kills the agent and everything it started, as for Claude Code.

**What a harness reports** decides what the room can do with it:

| | Claude Code on Anthropic | Claude Code on another service | Agent over the protocol |
|---|---|---|---|
| Tokens per turn | yes | yes, as the service counts them | the `usage` of the turn's end if the agent sends one (OpenCode and Codex do), else the context size it reports (Qwen Code), else an estimate from text length; `stats.json` says `tokens_estimated` for the last two |
| How many of them were read from the cache | yes | yes, if the service says so | yes, if they are in the `usage` (`cachedReadTokens`) |
| How full the usage limit is | yes | no | no |
| "Limit reached" | status 429 or the usual wording | the same | the usual wording in the agent's error |

A peer that reports no usage limit shows "its harness reports no usage limit" in `agora peers`; work is not moved away from it in advance, and a limit error still hands its package to another peer.

Agents count differently in `usage`: OpenCode and Codex report the tokens of the turn, with cached input apart, while the protocol's draft describes a total of the session. The adapter decides on the second report, where a total has grown by about a whole context and the tokens of a turn have not, and keeps the answer for the session. `AGORA_ACP_TRACE=<file>` writes every message exchanged with an agent to a file, prompts and answers included, to see what an agent really sends ([three agents compared](docs/measurements/2026-11-real-agents.md)).

**External.** A profile whose prompts go to a service other than Anthropic's or the machine itself is marked `external`. In a directory with a file `.agora/no-external`, or below one, sessions of such a profile do not start: the opener's `agora discuss` fails before anyone is invited, and a joiner declines the room with that reason. This guards a project on the machine that holds the file. It does not stop a room's messages from reaching an external peer elsewhere.

## 6. Splitting work

**Capacity.** Claude Code prints a `rate_limit_event` with every turn: the utilization of the five-hour and the seven-day window and when each resets. The daemon keeps the tighter of the two as the peer's capacity, sends it to all peers (`STATUS`) and shows it in `agora status` and `agora peers`. A peer counts as limited when the event's status is not `allowed`, when utilization reaches 97 %, or when a turn fails with a limit error.

**Splitting.** A peer proposes a split with `SPLIT_WORK`, one line per package in the form `- <peer name>: <package>`. Where a name stands alone on its line, the list or the paragraph below it is the package. When the room then reaches consensus it enters the work phase. A later plain `PROPOSAL` replaces the split.

**A go before the work.** Two switches put a human between the agreement and the work. Neither is on by default.

Everything that waits for a go has a random code of its own. It is shown only together with all there is to read about what waits, by `agora rooms <room>`, `agora discuss` and `agora wait`, and `agora go <room> <code>` starts exactly that. If something else waits by then, or the go names no code, nothing starts, and the answer shows what waits now and its code. So nothing depends on whether the daemon thinks that a human has seen something: a command can be stopped before it has printed anything. `agora rooms` and the events name a room that waits, and no code.

- *On the opener's machine:* a room opened with `agora discuss --approve` pauses once a split is agreed. `agora discuss` returns the split, each package with its peer and branch, and the proposal in full, because that is what the sessions work by. The room publishes `HOLD`. `agora go` starts the work phase and prints the split it started. If the peers agree on another split meanwhile, for example because a human said something on another machine, that one has another code. `agora say <room> "<text>"` is published as a human's message instead: every peer gets at least one more turn, the earlier answers no longer count, and the room waits again when the peers have agreed again. `agora cancel <room>` closes the room with what was agreed as its result and no work. Without any of these the room closes the same way after an hour.
- *On a machine that receives a package:* with `agora trust <name> --work ask`, a `WORK` message from a room that peer opened is held. `agora rooms <room>` shows the package with everything the session will be told about it: the plan, what is known about its state after a handover, and what was said before this machine joined. That is put together when the human is asked, and the session, one of its own, gets exactly this. An event `work-waiting` is written, and `agora go` on that machine lets the session build it. No other package takes its place before it is decided. A second one waits behind it, and gets a code of its own when its turn comes. `agora cancel <room>` reports the package as blocked, "a human on <name> refused the package". A task (`agora delegate`) waits in the same way, before any session starts, for up to 55 minutes; the peer that sent it is not told that it waits. It waits no longer than that peer does: when the command there ends without an answer, by `agora panic` or because the time is up, or when its daemon has restarted, the task is gone here. Up to eight tasks of one peer can wait. The machine tells the room (`HOLD`), so the log on every machine shows where the package waits. The opener waits for the report as for any package, up to the time a package may take.

Before the go, a machine with one of these switches starts only sessions that read, and none of its files change: the opener's with `--approve`, the receiving one with `--work ask`. With `--approve` no package is started on any other machine either. A discussion session with full rights there could still change files on its own. Claude Code's `auto` mode and the rules of the room hold it back, and a harness without such a check only reads while a room discusses (section 5); `--work ask` on that machine rules it out.

**Limits.** `--work-minutes N` is the time one package may take, 60 by default; the opener sends it with `WORK`, and a session that runs longer is stopped and its package reported as blocked. `--work-tokens N` is a cap on the work phase: tokens are only known when a package reports, so the cap cannot stop a package that is running. It keeps further packages from starting, which matters when a peer has several packages or a package is handed over.

**Work phase.** Every package gets the branch `agora/<room>/<peer>`. The opener's daemon sends `WORK` to each owner; all peers work at the same time, one package per peer at a time, each in its own clone. A session is told to start the branch from the current HEAD, or from origin's main branch if its clone is still on the branch of an earlier room and the work does not build on that, and to say which. It is told to commit on its branch, to push it if it may, to run the checks that exist for what it changed, and to report `DONE` or `BLOCKED` with what it did and which checks ran. When all packages are reported, the opener's session writes the result for the human. The daemon does not merge and commits nothing; one branch per peer is what keeps peers apart. Nor does it switch back: afterwards each clone is still on the branch of its package. The report on a package names it by its number and the first 80 characters of its title; the `WORK` message has all of it.

**Reports are checked.** A report is not taken on trust in two places.

- A reply that starts with neither `DONE` nor `BLOCKED` is no report. The session is asked once more; if it still does not report, the package is `BLOCKED` with the start of what the session said. Before version 0.4.0 such a reply counted as done; in a real run a model wrote a tool call as text and nothing else, and the room closed with "work finished".
- To what a session reports on its package the daemon of that machine adds what git says there, whether it is `DONE` or `BLOCKED`: `Checked on <peer>: <branch> is at <commit> "<subject>" and pushed`, or "not pushed: it exists on that machine only", or "there is no branch … so nothing was committed for this package", and how many changed files are not committed. What git could not read is said to be unknown, never to be missing. It reads (`rev-parse`, `log`, `status`) and judges nothing: a package that needed no commit is still done. "Pushed" means what that clone knows about origin. Git is asked apart from everything else the daemon does and given up after 20 seconds, because a clone can be on a drive that does not answer; the line then says that nothing is known of the branch. Up to version 0.6.2 only a `DONE` had this line.

**Files on more than one branch.** When the work phase is over, the opener's daemon fetches the branches that were worked on, with 20 seconds for all of them, and compares them two at a time, with 20 seconds more, as they are on origin: what each one changed since it parted from the other one, from origin's main branch and from what earlier rooms left (`merge-base`, `diff-tree`). Below the result it names every file that was changed on more than one of them, with the peers that worked on those branches; 20 at most, and how many more there are. A renamed file counts under its old and its new name, and a deleted one counts too. A branch that this machine could not fetch or compare is named, and the result says that the comparison is incomplete. So is one whose last report does not end with git's word that all commits are pushed: some were not, the report was withheld, its machine left or runs a version that adds no such line to a `BLOCKED`. Files that are not committed are not compared. The session that writes the result has no part in this, so it costs no tokens and is what git says. A file name with a term of the block list keeps the result from the peers, like any other text in it. The comparison is about names, not contents: such a file may still merge without a conflict, and branches without one may still not fit together. A branch that was merged into the main branch meanwhile is compared with the others all the same; if only its first commits were, these do not count. What the main branch got from others can count as the change of a peer: of one whose clone knew it while the opener's does not, and of one whose branch is merged already.

The branches of a room can start from work of an earlier room that nobody has merged. What the branches of other rooms, `agora/<other room>/…`, had on origin when the work phase began is no change of this room. So before the opener's daemon sends the first package, it fetches these branches, given up after 20 seconds, and notes the last commit of each, 100 at most, the newest first. Afterwards nobody could tell: a later room can go on from this room's branches, and then has its commits too. Nothing of this comes from the peers, so it does not matter which version they run; an opener with 0.7.0 does not do it. If origin does not answer, what the opener's clone knew of these branches counts. In doubt the earlier work counts as a change of this room, because a file too many in the list is better than one too few. That is so if it came to origin only after the work phase had begun, for example with a branch of this room. It is also so if a branch of this room has merged it with other work, such as commits of its own, newer ones of the main branch or a second branch of the earlier room, because a file where that merge took one of the two sides would look untouched. And it is so where the time runs out, as it can in a very large repository: the branches are compared without the earlier work first, and that answer stands. Where a file is left out of the list because of the earlier work, the result says that this work is not counted and can still conflict.

**Progress.** While a session works on a package, the daemon of that machine looks at the package's branch in its clone every 30 seconds. New commits, pushed or not, become one line in the room's log on every machine, with the subject of the newest, for example `[progress] Heimserver, package #2: 3 commits, the last one: Add the parser`. `agora watch` shows it. A package has 20 such lines at most, and none after its report, after `agora panic` on the machine that works on it or on the opener's, or once git took longer than 20 seconds there. If the room ends on the opener's machine for another reason while a package is being built elsewhere, the session there works on until it is done, and its daemon goes on writing the lines into its own log; nobody else gets them.

These lines are for the humans who follow the room; no session of the room is told them. A commit subject is something another agent wrote, outside of its turn and of its report. Put before a session, it would be one more way for one agent to steer another, and every peer would pay tokens for it. No session needs it either: the taker of a package and the session that writes the result are told what git says when they start. So such a line is no message of the room: it has no number, is not sent again after a lost link and not told to a late joiner, causes no event, and counts for no turn, no budget and no time limit. It goes past the room's queue, so the opener shows it while its own session works. The opener takes lines only from a peer that works on a package at that moment, and only 20 for each package. The other machines write down what the opener passes on, as with every message of the room, and count nothing. The block list holds for them as for every message to a peer. A line in a message that looks like one gets `| ` in front, as with the head of a message. A question or a task has none, because there every `SAY` is the answer.

**Takeover.** When a peer reaches its usage limit, in the work phase or before a package starts, the package goes to the peer with capacity that has the least to do (`HANDOVER`), together with the branch name; the taker is told to fetch that branch and continue. The `LIMIT` report carries what git says on the machine that stopped, and the taker gets it with the package (`note` of `WORK`): the branch's last commits, whether it is pushed, and the changed files that are not committed. A session cannot write this itself once its limit is reached, which is why the daemon does, and why every session is told to commit and push after each step that stands on its own. What was not pushed stays on that machine; the note says so and moves nothing.

The taker does not depend on that report. Whenever a package changes hands, for a limit, a peer that left or one that did not report in time, the taker's own daemon fetches the package's branch from origin (one `git fetch` of that branch, without tags or submodules, given up after 20 seconds, never asking for a password) and tells its session what is there: the last commits, or that origin has no such branch. It says the latter only if origin answered that (`git ls-remote`, asked if the fetch fails, within the same 20 seconds). If origin could not be reached, the session is told that nobody knows what was pushed, and to fetch before it starts. Every session is told to end its commit messages with a line `Next: <what is left of this package>`; the taker is given that line of the last commit on origin. So the note describes what can be fetched, and the intent travels with each push. This fetch and the two for the comparison of branches (above) are the one thing the daemon changes in a clone: the remote-tracking refs of branches that begin with `agora/`. If nobody has capacity left the package is reported as blocked. In the discussion a limited peer takes no further turns. If the opener's own session is limited, the overview is assembled from the log without a model.

The token budget of a room (`--tokens`) applies to the discussion; `--work-tokens` is the cap for the work phase.

## 7. Everyday commands

A room is the expensive way to involve a peer. Three commands do less and cost less. None of them starts a session on the calling machine; only the peer spends tokens.

| Command | What happens on the peer |
|---|---|
| `agora ask "<question>" --with <peer>` | one turn that answers the question |
| `agora delegate "<task>" --with <peer>` | one long turn that carries out the task, on the branch `agora/<id>/<peer>` if it has a clone of the project, and reports `DONE` or `BLOCKED` |
| `agora review --with <peer> [--base <ref>]` | one turn that reviews the diff of the working tree against the base; the diff travels in the message (up to 150 kB), so nothing has to be pushed |

They use the invitation of a room with `mode` set to `ask` or `task`, so the same rule decides whether the peer starts at once or waits for `agora accept`.

`agora peers` lists everyone: reachable directly or through a relay, how many rooms each is working on (`BUSY`), and how much of its usage limit is used. A peer's limit is known once a session has run there.

### `agora demo`

`src/demo.rs` runs a whole room on one machine for someone who has neither a second machine nor an account. It creates a temporary directory with two data directories, a bare git repository and a clone for each peer, then drives the normal commands (`setup`, `open`, `join`, `approve`, `discuss`). Daemons, link, room, work phase and git are the real code. The sessions are the binary itself: the daemons start it in place of `claude` with `AGORA_DEMO_AGENT` set, and it answers the stream-json protocol from a script and reports zero tokens. Git runs with its own configuration, so the user's signing and hooks do not apply. At the end, on Ctrl-C and when the terminal is closed, both daemons stop and the directory is removed; `--keep` leaves it. Like every link, the demo's needs the internet to find the other daemon through iroh's public servers.

## 8. Shared memory and events

Every network has one shared memory, replicated to all its peers, under `shared/<network>/`:

| Path | Content |
|---|---|
| `<id>.md` | one entry per file, with title, importance, author and clock in the front matter |
| `INDEX.md` | one line per entry of importance high or normal |
| `archive/<id>.md` | entries of importance low |
| `history/<id>.<clock>.md` | older versions of changed entries |
| `entries.json` | what the daemon replicates |

A peer's private Claude memory is never read or written.

**Writing.** `agora remember "<text>" --title "<title>" --importance high|normal|low`. The id is derived from the title, so writing the same title again replaces the entry. `agora memory` lists, `agora memory show <id>` prints, `agora forget <id>` removes on all peers.

| Importance | Effect |
|---|---|
| `high` | every peer records an event, and sessions running in rooms are told the title on their next turn; they fetch the text only if they need it. Of an author with limited rights they are told only that there is one |
| `normal` | listed in the index |
| `low` | archive only |

**Replication.** An entry carries a logical clock and is signed by its author with the peer key. A peer accepts an entry when the sender and the author are members of the network, the signature is valid, and (clock, author) is higher than what it has; the replaced version goes to `history/`. A clock more than a million ahead of the receiver's is refused, and so is an entry whose id is none that a daemon makes from a title (small letters, digits and single dashes) or that has no title one can see: its file could be taken for that of another entry, or for a note that a human wrote. Accepted entries are passed on to all other connected members. When a link comes up, both sides send all their entries, which is how a peer that was offline or has just joined catches up.

The author shown for an entry is the name this machine knows that peer by, not what the entry says about itself.

**Room results.** When a room opened here closes with a result, the result is saved as `Room <id>: <topic>` with importance normal (`agora discuss --remember high|normal|low|none`).

**Block list.** `agora block add <term>` names text that must never leave this machine. It is matched word for word, without regard to case, to how much space or which line break is between two words, to characters that leave no mark on the screen, or to how a letter is written where Unicode has several ways (`ü` as one character or two, `ß` or `ss`). `Mueller` is another word than `Müller`.

- *Memory:* `agora remember` and room results that contain a term are refused.
- *What a human sends:* `agora ask`, `agora delegate`, `agora review` (the diff is part of the question), the topic of `agora discuss` and `agora say` are refused with the term named.
- *The project:* its address goes along with every invitation, so a command in a repository whose address has a term is refused too. `--project none` leaves the project out.
- *Entries that are there already,* written before the term was listed or by a peer: they are not sent any more, also not passed on. `agora block add` names them. `agora forget` always works. A deletion carries the id of the entry, which was made from its title, and nothing else of it; a peer that never got the entry learns the id with that, and `agora block add` says so.
- *What a session sends:* every message to a peer passes one place in the daemon. A text with a term is replaced there by a line that says it was withheld: a contribution, a report on a package, a result, the title of a package, what a late joiner is told. The kind of the message stays, so a room goes on. The machine writes an event `withheld`.

Not covered: a paraphrase, the names of peers and of branches, what a session commits and pushes, and what the model's service sees of the session's own reading.

**Obsidian.** `agora obsidian <vault folder>` connects the memory with an Obsidian vault in both directions.

- Outwards: new and changed entries of importance high and normal are written to `<folder>/agora/<network>/<id>.md`.
- Inwards: the daemon looks at that folder every three seconds. A note that is new or has changed becomes an entry on all peers, written by this machine. The title is the `title` of the front matter or the file name, the importance the `importance` of the front matter or normal. A note under another name than its id is renamed to `<id>.md`, with the front matter added.
- A note that has the id of an entry as its name and reads back as that entry is left alone, so entries from other peers are not imported again as changes. Nor is a note that still holds an earlier version of its entry, because the vault was not mirrored to for a while: it is brought up to date.
- The block list applies: a note with a blocked term stays out of the memory. Deleting a note does not delete the entry; `agora forget <id>` does.

**Events.** The daemon appends join requests, invitations, changes to the member list, paused and closed rooms, waiting work and high-importance entries to `events.log`. An event is one line. Of a peer's text it holds at most a short extract, and nothing if that peer has limited rights here, because the plugin's monitor puts events before the session a human works in. One peer can cause 30 events in ten minutes, and all peers that ask to join together as many; an event `quiet` says when more are left out. `agora events` prints the last ones, `agora events --follow` each new one as it happens. `agora notify '<command>'` runs a shell command for every event, with the event in `AGORA_EVENT_KIND` and `AGORA_EVENT_TEXT`; that is the hook for a message to a phone. On Windows it runs in `cmd`, which puts a variable into the line before it reads that line. So there the characters that mean something to `cmd` are replaced in the text, `"` by `'` for example. That is tested as a function only, not with `cmd`.

## 9. Messages

Messages are authenticated by the QUIC connection: a link belongs to exactly one peer key. They are not signed one by one, with the exception of memory entries, which travel further than one link.

| Message | Fields | Purpose |
|---|---|---|
| `PEER_HELLO` | `peer_name`, `network`, `proof` | ask to join, or reconnect as a member |
| `PEER_PENDING` | | the request waits for a human |
| `PEER_APPROVE` | `peer_name`, `members`, `version` | admitted; the member list |
| `PEER_REJECT` | `reason` | refused |
| `MEMBERS` | `network`, `members`, `version` | the member list; a peer missing from a newer one has been revoked. Section 4 says what a list may change |
| `HEARTBEAT` | | keep-alive |
| `STATUS` | `capacity` | utilization, reset time, limited or not |
| `BUSY` | `rooms`, `harness` | how many rooms the sender is working on, and which harness profile its sessions run on |
| `ROOM_INVITE` | `room_id`, `topic`, `turn_budget`, `token_budget`, `project`, `participants`, `mode`, `catch_up`, `seq`, `lean` | invite into a room, or ask a question, or hand over a task |
| `ROOM_JOIN`, `ROOM_DECLINE` | `room_id`, `reason` | answer; a decline during a room means the peer leaves |
| `SAY` | `room_id`, `kind`, `text`, `tokens`, `cached`, `extra_turns`, `package`, `n` | joiner to opener: a contribution, a human's message, or a report on a package; `cached` is how many of the `tokens` were read from the cache, and empty if the sender does not know. The opener takes at most `tokens` for it |
| `DISCUSS_MSG` | `room_id`, `seq`, `from`, `from_name`, `kind`, `text`, `turns_left`, `next` | opener to joiners: a numbered message and who speaks next |
| `WORK` | `room_id`, `package`, `title`, `branch`, `taken_from`, `minutes`, `note` | work on this package now, for at most this long; after a handover with what the first owner's machine reported |
| `RESEND` | `room_id`, `from_seq` | send the room's messages again from this number |
| `ROOM_PING` | `room_id` | do you still have this room? |
| `ROOM_CLOSE` | `room_id`, `reason`, `result`, `panic` | the room is closed; `panic` says that a human ended it with `agora panic` on the opener's machine (section 4), and `reason` is only shown |
| `MEM_PUT` | `entry` | a version of a shared-memory entry |

Besides the kinds a session may send (section 5), the daemon publishes `BRIEF`, `KNOWN_MISSING`, `HUMAN`, `JOIN`, `TURN`, `HOLD`, `WORK`, `DONE`, `BLOCKED`, `HANDOVER`, `LIMIT` and `LEFT`. A line about progress (section 6) is a `SAY` of the kind `PROGRESS` without a package and with the counter 0, and a `DISCUSS_MSG` of that kind with the number 0. 0.6.1 and 0.6.2 ignore both, so a machine with one of these versions shows no such lines and, as the opener, passes none on.

The wire format does not affect token use: a model only ever sees the rendered line and the text.

## 10. Claude Code plugin

The repository is itself the plugin and its marketplace.

| Part | File | What it does |
|---|---|---|
| Manifest | `.claude-plugin/plugin.json`, `marketplace.json` | name, version, the hosts the launcher reaches |
| Launcher | `bin/agora`, `bin/agora.cmd` | on the Bash tool's path, `agora` for macOS, Linux and Git Bash, `agora.cmd` for PowerShell and cmd; on first use downloads the binary of the plugin's version for this platform from the GitHub release, checks it against `SHA256SUMS`, stores it under `~/.agora/bin/` |
| Skill | `skills/agora/SKILL.md` | tells a session when to use which command, to offer a peer's help on large tasks instead of imposing it, and what only the user decides; costs one line of context until it is used |
| Hook | `hooks/` | at session start runs `agora status`, which starts the daemon on a machine that is set up |
| Monitor | `monitors/monitors.json` | runs `agora events --follow`; Claude Code passes each line to the interactive session |

Nothing is written into the user's `CLAUDE.md`. Monitors are an experimental Claude Code feature and run in interactive sessions only. Channels are not used because they need an MCP server.

Releases ([how to make one](CONTRIBUTING.md#releases)): a tag `vX.Y.Z` makes `.github/workflows/release.yml` build the binary for seven targets, write `SHA256SUMS` and publish a GitHub release; the tag, `Cargo.toml` and `plugin.json` must carry the same version. The launcher on `main` downloads the version `main` names, so `main` gets a version only after its release, and CI checks on `main` that the files are there (`tests/check-release.sh`).

Verified: `claude plugin validate` passes; the launchers against a local stand-in for a release (download, reuse, tampered binary refused, missing checksum refused), as part of CI on Linux, macOS and Windows, there in Git Bash with the hook and in Windows PowerShell 5.1, which also downloads a published release once; the release workflow has built all seven binaries for every release; the plugin installs from the marketplace, and a session then finds `agora`, which downloads the released binary and runs it. The plugin adds about 130 tokens to every session. Not verified: the hook and the monitor in an interactive session, and the released files for Linux on ARM64, which nothing has run. CI tests a build of its own and does not run the released files, except for the one download on Windows.

## 11. Measuring

`agora stats` lists the rooms this machine took part in: messages, turns, input tokens per turn and how many of these came from the cache (`-` if that is not known, as for rooms before 0.8.0), output tokens, seconds, and for rooms opened here the total over all peers. `timeline.tsv` records when each message of a room was published. `agora bench` measures the fixed context of one turn on the local machine, with real sessions on the smallest model:

| Session | Input tokens of a turn that says one word |
|---|---|
| default headless session (7 connectors, 188 tools), tools off | 195,258 |
| without connectors, tools off | 3,743 |
| room session: no connectors, built-in tools | 23,994 |

Sessions that load a large `CLAUDE.md` and memory, or read files during a turn, use more: 42,000 to 101,000 input tokens per turn in the measured rooms. The measurements are in [docs/measurements](docs/measurements/).

## 12. Not built

| Missing | Note |
|---|---|
| Resuming a room after the opener's daemon restarts | design in [docs/design/room-resume.md](docs/design/room-resume.md) |
| Running the daemon as a system service | it starts on demand and with the plugin's hook; it does not start at boot |
| Moving work that was not pushed | on a handover the taker is told which commits and files exist on the other machine only; nothing transfers them |
| A review phase after the work phase | each peer reviewing the other's branch would have caught part of what the measured run got wrong |
| A board per room and file reservations | a late joiner gets a summary of the log instead; one branch per peer keeps work apart |
| Knowledge levels beyond invitations | no peer card, no mirroring of a peer's Claude memory or other sources |
| A lifetime for networks | networks are permanent until a peer is revoked |
| A log of what remote peers triggered | room logs and `daemon.log` exist; there is no separate audit log |
| A protocol version, and signatures on room messages | peers must run compatible versions; room messages rely on the authenticated link, so a joiner takes the opener's word for what the others said |
| Signed changes to the member list | a list is taken from a member with full rights as a whole; who approved or revoked whom is not recorded in it. Two honest members whose versions a third one with full rights has driven far apart can miss each other's approvals until it is revoked |
| Replication that sends only what the other side lacks | everything is sent when a link comes up, which is fine for a few hundred short entries |
| Profiles for one's own and other people's machines | level and rights are set per peer by hand |
| Adapters of their own for Codex and Pi | both offer more than the Agent Client Protocol carries: Codex a real usage-limit signal, Pi the smallest start; see [docs/design/other-harnesses.md](docs/design/other-harnesses.md) |
| Several participants on one machine | one machine brings one session into a room; a strong and a cheap model side by side need two machines today |
| Telling each session which harness the others run on | the rules of a room call the others "coding agents"; `agora peers` shows the harness to the human |
| Lean start switches per agent | a Claude Code session is started without connectors and with only the tools it needs; for agents over the protocol only the connectors are left out |

Not tested: traversal of a real NAT between two networks; Windows beyond `agora demo`, the launchers, the hook and the unit tests, among them the end of a session, which CI runs there; a real usage limit (it was simulated; utilization and reset time were read from real sessions); the work phase's takeover with real sessions; an agent writing to the shared memory on its own; peers on different accounts; the addresses of the providers the presets point at (sessions, rooms and work phases on other models ran through a reseller); the agents the presets name besides OpenCode, Qwen Code and Codex.

Known weak spots: a peer that is a member of two networks shared with the same peer uses one link, and member lists of the second network do not travel over it. An approved peer can still fill another peer's shared memory or its room queue; approval is the boundary, not a quota. `(human)` after a name says that the message came from `agora say` on that peer's machine; it is worth as much as that machine. A member with full rights can remove any other from the network, this machine included; what was limited here stays limited afterwards. Rules that need both sides, such as a revocation that no list undoes, hold on machines with 0.6.2 or later only.
