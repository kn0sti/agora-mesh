# Changelog

Notes for versions before 0.6.2 are on the [releases page](https://github.com/kn0sti/agora-mesh/releases).

## 0.8.0

This version closes security flaws that 0.7.0 still has, see [Security](#security) below and the [advisories](https://github.com/kn0sti/agora-mesh/security/advisories). Update every machine.

### Added

- **How many tokens were read from the cache:** `agora ask`, `agora delegate`, `agora review`, the last line of a room and `agora stats` say so, for example `63004 tokens, 52000 of them read from the cache`. Nothing is said of a peer that does not report it, because it runs 0.7.0 or earlier or its harness does not say; a sum with such a peer in it says `at least`. Budgets count all tokens, as before.

### Changed

- **`agora panic` on the machine that opened a room also ends the sessions of the other machines in it.** Before, a session that was building a package there finished it first, for up to an hour and for a room that nobody follows any more. Now it ends at once, with its commands, and its machine writes into the log and the result of the room what git knows about the branch. Nothing in the clone is changed. Both machines need 0.8.0 for that. After `agora stop`, a logout or a lost link a package is still finished first.

### Security

- **The rights `talk` and `read`:** a message of a peer could bring the content of a file into such a session that these rights do not give it, and so could a message in a lean room, in a discussion with `--approve` or in one with `--work ask`. Claude Code puts files that a message names before the model by itself, which is now turned off for these sessions.
- **`agora go <room> <code>`:** a go names what it is for. The code is shown with the split, the package or the task, by `agora discuss`, `agora wait` and `agora rooms <room>`. If something else waits by then, or you leave the code out, nothing starts, and you see what waits. Before, the go started whatever was waiting at that moment, and only its answer said what. The proposal in front of a go is now shown in full, however long it is; it was cut after 20,000 characters.
- **Rights that you lower while a room works:** the next package gets a session with the rights the peer has by then. If an earlier package of that room had a session of its own, for example after `--work ask`, the next one went to that session and its old rights.
- **Invitations:** as long as the daemon runs, a room id that you were shown with an invitation never stands for another one, also after it was withdrawn or declined. `agora accept` prints what it accepted.
- **Shared memory with `agora obsidian`:** an entry of a peer could become one of this machine, signed by it, when its note in the vault was read back. That happened by itself with some long titles.
- **`agora approve` for a peer that was a member before:** it keeps the rights and `--work ask` it had here, unless you name other rights with `--rights`; `agora trust <name> --work auto` lifts the other. Before, the command that the event names gave it full rights, and in a network with other members it could bring that about by leaving and asking again.
- **`agora notify` on Windows:** what a peer wrote could become a part of the command. The characters that `cmd` acts on are now replaced in the text of an event.
- **Block list:** a term was not found where its letters are written in another way: `ü` as two characters, as in file names from a Mac, or `ß` as `SS`.
- The daemon's output shows nothing of a refused memory entry that a terminal would obey.
- `agora approve <name> --words "<words>"` takes all eight words only. The four that a version before 0.6.2 shows were enough for it.

### Fixed

- **A room that agreed on the work closed without doing it.** This happened in about every third run with real sessions (Claude Haiku), and did not in the 15 after the change. Four things caused it:
  - Each peer waited for the work phase, or for the name of its branch, while only a `SPLIT_WORK` that everybody agrees to starts it. The rules now say so. If a room is about to close without a split, the session that would write the result can divide the work instead, and the others are asked once more, with up to two more turns each.
  - A split was not recognised if something stood behind a name, as in `- Laptop (branch docs): the readme`, or if the package stood below it.
  - `SPLIT_WORK (revised)` on the first line was taken for a proposal, and other kinds with a remark behind them too.
  - A peer that had agreed to a plan took the split that followed for the go, and worked on a branch of its own. While a split stands, its turn now says that nobody works yet.
- **What a human says while the peers agree on a split counts before the work starts.** `agora say` during a turn came too late for that turn, and the work could begin although nobody had answered it. Now each peer that had agreed answers once more, with at least one turn left for it. The author of a split that takes it back no longer counts as agreeing to it.
- An agreement with a condition on its first line, such as `CONSENSUS (once the tests are mine)`, is an objection and no longer starts the work.
- **What a command of a session left running ends with the session, on Linux.** A command in the background whose shell had ended was not found by `agora panic`, `agora stop` and the end of a room, and could still commit and push. Now every session has an ID of its own (`AGORA_SESSION_ID`), and all that was started with it is ended. That includes what was meant to go on, with `nohup` for example. What runs in a terminal of its own, such as a window in `tmux`, is left alone, because it may be yours. On a Mac this is still not found.
- **On Windows a session ends with everything it started.** Only the agent itself was ended, and a command that it was running went on. If the daemon dies, its sessions now end too.
- A daemon that a command starts no longer ends when that command is stopped with Ctrl-C.
- `agora demo` could leave a daemon running when it was interrupted while its two peers were still connecting.
- **Files changed on more than one branch:** a room whose branches start from the unmerged work of an earlier room also named files that nobody had touched in it. What was on the branches of other rooms on origin when the work phase began no longer counts as a change of this room, and the result says so where it can still conflict. Where that is in doubt, for example because a branch merged the earlier work with something else, it still counts: rather a file too many than one too few. Only the machine that opens the room needs 0.8.0 for that.

## 0.7.0

What happens to the work is easier to follow, a machine that stops really stops and says so, and what git could not find out is no longer told as if it were not there. 0.6.1, 0.6.2 and 0.7.0 work together, so you can update one machine after the other. After the update run `agora stop` once: the old daemon goes on until then.

### Added

- **Files changed on more than one branch:** when a room closes after a work phase, the result names every file that was changed on more than one of the pushed branches, and by whom. If a branch could not be compared, or its last report does not say that all of it is on origin, the result says that the comparison is incomplete ([#32](https://github.com/kn0sti/agora-mesh/issues/32)).
- **Progress during the work phase:** while a session works on a package, its new commits appear in `agora watch` on every machine as a short line with the subject, at most every 30 seconds and 20 times per package. The lines are for humans only: no session is told them, and they cost no tokens. Machines on 0.6.1 or 0.6.2 do not show them, and in a room opened on one of these every other machine shows only its own. `AGORA_PROGRESS_EVERY=0` turns them off for the packages of a machine. A package that is done sooner shows none ([#33](https://github.com/kn0sti/agora-mesh/issues/33)).

### Changed

- The report on a package that ends as blocked now comes with what git says about its branch too, as one that is done always did.
- `agora discuss`, `ask` and `delegate` are refused in a repository that git cannot read. Before, they went on without the project and did not say so. `--project none` leaves it out.
- **A machine that is stopped takes leave of its rooms.** `agora stop`, a logout and a `kill` tell the other peers at once: a room that was opened there closes on the other machines too, where a session that is just building a package finishes it first, and from another room that machine drops out, so that a peer that is there takes its package over. Before, the others heard of it when the daemon was back, or waited for up to 65 minutes; for a machine on 0.6.1 or 0.6.2 that stops they still do.
- **The branch of a package** starts from origin's main branch if the clone is still on the branch of an earlier room and the work does not build on that. Before, it always started from the current HEAD, so the unmerged work of one room was in the branches of the next. Each clone stays on the branch of its package afterwards, also the one you started the room in: switch back before you go on.
- After a consensus without a split of the work, the last line of the result says `no work phase`, and the session that writes the result is told to say so if the topic asked for work. The critic of a plan in such a room is asked to answer with a split.
- A message that begins with a sentence and has its kind on a later line of its own counts as that kind. It counted as a proposal.
- Reports on a package repeat only the first 80 characters of its title, the subject of a commit is in quotation marks, and a peer that takes a package over is told the last commits of the branch without those of the main branch. Token counts say that they include what is read from the cache.

### Security

- **`agora panic` and `agora stop` end the commands that a session is running.** Claude Code gives each command a process group of its own, which was not killed: a command that was running could still commit and push. The same holds for every session that ends, also at the normal end of a room: what it started and did not end itself, a development server for example, ends with it. On Windows the daemon still ends only the agent itself.
- **Limits:** if you lowered a peer's rights, or set `--work ask`, while its session was just being started and git was still looking for the clone, that session got the old ones. It now gets the new ones.

### Fixed

- Commands that were called at the same time while no daemon ran each started one. All but one were out of reach afterwards, also for `agora stop` and `agora panic`. A data directory now has one daemon at a time (`daemon.lock`), and a command right after `agora stop` waits until the old one is gone.
- `agora watch` came to no end on a machine that left the room or whose daemon was stopped, and `agora wait` did not know the room. The rooms of a daemon that was killed are closed when the next one starts.
- **Takeover:** if the machine that takes a package over could not reach origin, its session was told that origin has no branch for the package and that nothing was pushed, and to start from the plan. It is now told that this is not known, and to fetch before it starts. "Origin has no branch" is said only if origin answered that.
- **"Could not look" is not "not there"** in other places either: the line `Checked on <peer>: …` no longer says that there is no branch, that commits are not pushed, or nothing about changed files, if git could not read them. A session is no longer told that its machine has no clone of the project if one of the registered clones could not be read, and `agora project list` says which. `agora memory` no longer calls a damaged memory empty, and `agora setup` makes no new identity if `state.json` is there and cannot be read.
- A git that hangs, for example because a clone is on a drive that does not answer, no longer stops the whole daemon when a package is reported or taken over, when a room is joined or opened, or when `agora project` looks at the clones. It is given up after 20 seconds, and the report says so.
- A commit subject with a carriage return in it could split the line that git's findings are on.

## 0.6.2

A security release, from a review of the whole code. **Update every machine**: what it protects holds on a machine once that machine runs it. 0.6.1 and 0.6.2 work together, so you can update one after the other. After the update run `agora stop` once: the old daemon goes on until then, and the new command says so. Then look at `agora status`: it lists every member and the rights it has on your machine. **Peers you revoked before the update are not remembered as revoked.** If a machine that was away has brought one back, revoke it again. The advisory is [GHSA-f3ff-hqqw-xpq5](https://github.com/kn0sti/agora-mesh/security/advisories/GHSA-f3ff-hqqw-xpq5).

### Security

- **Packages:** the branch of a package has to be one of the room before the daemon runs git with it. Before, the name another peer gave went to git as it was.
- **Member list:** a peer that you revoked stays out until you approve it again on the same machine, also when that machine leaves the network and joins again. A member list from another peer could bring it back, without the limits it had.
- **Member list:** a peer with limited rights (`read`, `talk`) can no longer get around them with a second identity, take others or your machine out of the network, fill it, or change the names of peers. A version number that nobody can have reached by counting no longer pushes ours up.
- **`agora trust <name> --work ask`** also holds back a task (`agora delegate`), and questions and discussions of that peer only read. Before, it covered the packages of a room only. With `agora discuss --approve` your own session only reads until your go.
- **Invitations:** a session gets the rights the peer has when it starts, and a revoked peer's invitations are gone. `agora rooms` shows what kind of invitation it is, under the name you know the peer by. One of a kind this version does not know is declined.
- **`agora go`** for a package or a task counts for what was shown: `agora rooms <room>` shows all that the session will be told, the plan included, and the session gets exactly that. For a split you agreed to with `--approve`, the answer shows the split that starts.
- **A task that its sender stopped** (`agora panic`, or the time was up) no longer waits on the other machine, where a go would still have started it.
- **Command and daemon** show each other that they know the token before anything is sent. A command could be answered by another program of another user on the port of a daemon that was gone. Many open connections to that port no longer end the daemon.
- **Files:** `~/.agora` is closed to other users of the machine. Room logs, the shared memory and events could be read by them.
- **Texts from peers:** control characters are taken out before a terminal gets them, and a line that looks like the head of another peer's message is marked as quoted, also with invisible characters in it. Events hold only a short extract, and none of a peer with limited rights.
- **Approving:** both sides show eight words instead of four. The first four are the ones that 0.6.1 shows. A name shown for a join request stays with that peer, and `agora approve <name> --words "<words>"` approves only the request with these words. An approval never gives two peers one name.
- **Block list:** covers the address of the project, entries written before a term was listed, and terms with invisible characters in them. `agora forget` works for an entry whose title has a blocked term.
- **Before approval** a peer has 20 seconds to say who it is, and can send little.

### Changed

- A peer that another member approved starts with the lowest rights you have given any member of that network, also one that has left. If you limit nobody, that is `full`, as before.
- A peer has the same level, rights and `--work` in every network it shares with this machine. Where they differed, the lower ones hold.
- **A revocation no longer reaches machines that give the revoking one limited rights.** They write an event, and `agora revoke` has to be run there as well.
- A command in a repository whose address has a term on your block list is refused; `--project none` leaves the project out. `agora review` has this option now.
- If two peers have the same name, or one has the name of this machine, the later one gets it with the start of its ID, also in a network from before the update.
- `agora ask` and `agora delegate` withdraw an invitation that nobody took within two minutes.
- Tasks that wait for a go take no place of the two rooms a machine works in.
- `agora events` has the new kinds `members` and `quiet`, and `agora status` shows `work ask` and how many connections and join requests found no place.
- A daemon that is ended with SIGTERM, or whose terminal is closed, stops its sessions and removes `daemon.json`. One started with `nohup` goes on when the terminal is closed.

### Known limits

- Room messages are not signed: a joiner takes the opener's word for what the others said.
- A peer that delegates a task to a machine with `--work ask` is not told that the task waits there.
- A machine on 0.6.1 does not say when it stopped a task it had sent. The task then waits on the other machine until somebody there refuses it, or for 55 minutes.
- A member with full rights can still remove others from the network, and disturb how changes to the member list spread. `agora revoke` always holds on the machine it is run on.
