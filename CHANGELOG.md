# Changelog

Notes for versions before 0.6.2 are on the [releases page](https://github.com/kn0sti/agora-mesh/releases).

## 0.7.0

What happens to the work is easier to follow, and what git could not find out is no longer told as if it were not there. 0.6.1, 0.6.2 and 0.7.0 work together, so you can update one machine after the other. After the update run `agora stop` once: the old daemon goes on until then.

### Added

- **Files changed on more than one branch:** when a room closes after a work phase, the result names every file that was changed on more than one of the pushed branches, and by whom. If a branch could not be compared, or its last report does not say that all of it is on origin, the result says that the comparison is incomplete ([#32](https://github.com/kn0sti/agora-mesh/issues/32)).
- **Progress during the work phase:** while a session works on a package, its new commits appear in `agora watch` on every machine as a short line with the subject, at most every 30 seconds and 20 times per package. The lines are for humans only: no session is told them, and they cost no tokens. Machines on 0.6.1 or 0.6.2 do not show them, and in a room opened on one of these every other machine shows only its own. `AGORA_PROGRESS_EVERY=0` turns them off for the packages of a machine ([#33](https://github.com/kn0sti/agora-mesh/issues/33)).

### Changed

- The report on a package that ends as blocked now comes with what git says about its branch too, as one that is done always did.
- `agora discuss`, `ask` and `delegate` are refused in a repository that git cannot read. Before, they went on without the project and did not say so. `--project none` leaves it out.

### Fixed

- **Takeover:** if the machine that takes a package over could not reach origin, its session was told that origin has no branch for the package and that nothing was pushed, and to start from the plan. It is now told that this is not known, and to fetch before it starts. "Origin has no branch" is said only if origin answered that.
- **"Could not look" is not "not there"** in other places either: the line `Checked on <peer>: …` no longer says that there is no branch, that commits are not pushed, or nothing about changed files, if git could not read them. A session is no longer told that its machine has no clone of the project if one of the registered clones could not be read, and `agora project list` says which. `agora memory` no longer calls a damaged memory empty, and `agora setup` makes no new identity if `state.json` is there and cannot be read.
- A git that hangs, for example because a clone is on a drive that does not answer, no longer stops the whole daemon when a package is reported or taken over, when a room is joined or opened, or when `agora project` looks at the clones. It is given up after 20 seconds, and the report says so.
- A commit subject with a carriage return in it could split the line that git's findings are on.

## 0.6.2

A security release, from a review of the whole code. **Update every machine**: what it protects holds on a machine once that machine runs it. 0.6.1 and 0.6.2 work together, so you can update one after the other. After the update run `agora stop` once: the old daemon goes on until then, and the new command says so. Then look at `agora status`: it lists every member and the rights it has on your machine. **Peers you revoked before the update are not remembered as revoked.** If a machine that was away has brought one back, revoke it again.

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
