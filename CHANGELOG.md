# Changelog

Notes for versions before 0.6.2 are on the [releases page](https://github.com/kn0sti/agora-mesh/releases).

## 0.6.2

A security release, from a review of the whole code. **Update every machine**: what it protects holds on a machine once that machine runs it. 0.6.1 and 0.6.2 work together, so you can update one after the other. After the update run `agora stop` once, and look at `agora status`: it lists every member and the rights it has on your machine.

### Security

- **Packages:** the branch of a package has to be one of the room before the daemon runs git with it. Before, the name another peer gave went to git as it was.
- **Member list:** a peer that you revoked stays out until you approve it again on the same machine. A member list from another peer could bring it back, without the limits it had.
- **Member list:** a peer with limited rights (`read`, `talk`) can no longer get around them with a second identity, take others or your machine out of the network, or change the names of peers. A version number far ahead of ours is refused.
- **`agora trust <name> --work ask`** also holds back a task (`agora delegate`), and questions and discussions of that peer only read. Before, it covered the packages of a room only. With `agora discuss --approve` your own session only reads until your go.
- **Invitations:** `agora accept` uses the rights the peer has at that moment, and a revoked peer's invitations are gone. `agora rooms` shows what kind of invitation it is, under the name you know the peer by.
- **`agora go`** counts for the package that was shown, and `agora rooms` shows all that the session will be told with it.
- **Command and daemon** show each other that they know the token before anything is sent. A command could be answered by another program of another user on the port of a daemon that was gone. Many open connections to that port no longer end the daemon.
- **Files:** `~/.agora` is closed to other users of the machine. Room logs, the shared memory and events could be read by them.
- **Texts from peers:** control characters are taken out before a terminal gets them, and a line that looks like the head of another peer's message is marked as quoted. Events hold only a short extract, and none of a peer with limited rights.
- **Approving:** both sides show eight words instead of four. The first four are the ones that 0.6.1 shows. A name shown for a join request stays with that peer, and `agora approve <name> --words "<words>"` approves only the request with these words.
- **Block list:** covers the address of the project and entries written before a term was listed. `agora forget` works for an entry whose title has a blocked term.
- **Before approval** a peer has 20 seconds to say who it is, and can send little.

### Changed

- A peer that another member approved starts with the lowest rights you have given any member of that network. If you limit nobody, that is `full`, as before.
- A command in a repository whose address has a term on your block list is refused; `--project none` leaves the project out.
- If two peers have the same name, or one has the name of this machine, the later one gets it with the start of its ID.
- `agora events` has the new kinds `members` and `quiet`.
- A daemon that is ended with SIGTERM stops its sessions and removes `daemon.json`.

### Known limits

- Room messages are not signed: a joiner takes the opener's word for what the others said.
- A peer that delegates a task to a machine with `--work ask` is not told that the task waits there.
- A member with full rights can still remove others from the network.
