//! Who is a member of a network, and what a member list from a peer may change.
//!
//! Every member may approve and revoke, and lists travel from peer to peer with
//! a counter. What each peer may do on this machine is decided here only, and
//! so are three things no list can change: a revocation made on this machine,
//! the name a peer is known by, and the limits set for it.

use std::collections::HashSet;

use anyhow::{Context, Result, bail};
use iroh::EndpointId;

use crate::proto::{self, Member};
use crate::state::{Former, NetStatus, State};

/// The members a network can have, this machine included.
const MAX_MEMBERS: usize = 500;
/// A peer with limited rights here adds nobody beyond this many, so that it
/// cannot use up the places.
const MAX_BY_LIMITED: usize = 50;
/// How far one list can move our counter. It goes up by one with every change,
/// so a list that is further ahead was not counted. It is used all the same: a
/// member that refused it would miss the revocations of an honest peer whose
/// counter somebody else has pushed.
const MAX_AHEAD: u64 = 1 << 24;
/// The same for a peer with limited rights, which only makes our next change
/// count further. Whatever it sends, the others see nothing odd in our list.
const MAX_AHEAD_BY_LIMITED: u64 = 1000;
/// A network that is joined may have counted this far. It leaves room for more.
const MAX_JOINED: u64 = 1 << 62;
/// How many former members are remembered besides those revoked here.
const MAX_FORMER: usize = 500;

/// What a received list changed on this machine.
#[derive(Debug, Default, PartialEq)]
pub struct Change {
    pub added: Vec<Member>,
    /// No longer members of this network here.
    pub removed: Vec<Member>,
    /// In the list, but revoked on this machine: they stay out.
    pub kept_out: Vec<String>,
    /// Missing from the list of a peer that may not remove anyone here.
    pub kept: Vec<Member>,
    /// The list counts so far ahead of ours that its count was not taken over.
    pub far_ahead: bool,
    /// This machine is no longer in the network.
    pub left: bool,
    /// The sender's list is older than ours, or as old and different: it gets ours.
    pub reply: bool,
    /// Our list differs from the received one and counts further: it goes to every member.
    pub publish: bool,
}

fn rank(rights: &str) -> u8 {
    match rights {
        "full" => 2,
        "read" => 1,
        _ => 0,
    }
}

/// The lower of two rights.
fn lower(a: &str, b: &str) -> String {
    if rank(a) <= rank(b) { a } else { b }.to_string()
}

/// The counter of a list this machine is about to change: past everything it has heard of.
fn next_version(version: u64, seen: u64) -> u64 {
    version.max(seen).saturating_add(1)
}

/// Takes a peer out of a network and remembers what it was allowed here.
fn remember_former(state: &mut State, network: &str, peer: Member, revoked: bool) {
    let was_revoked = state.former.iter().any(|f| f.network == network && f.peer.id == peer.id && f.revoked);
    state.former.retain(|f| !(f.network == network && f.peer.id == peer.id));
    state.former.push(Former { network: network.to_string(), peer, revoked: revoked || was_revoked });
    while state.former.iter().filter(|f| !f.revoked).count() > MAX_FORMER {
        // The oldest one, but first those without limits: the limits still count, see `receive`.
        let spare = |f: &Former| !f.revoked && f.peer.rights == "full" && !f.peer.ask;
        let Some(i) = state.former.iter().position(spare).or_else(|| state.former.iter().position(|f| !f.revoked)) else { break };
        state.former.remove(i);
    }
}

/// A human on this machine approved a peer: it is a member with these settings,
/// whatever was decided about it before it left. Returns it as it is known here
/// now: somebody else can have got its name since it asked, and a limit it has
/// as a member of another network stays.
pub fn approve(state: &mut State, network: &str, mut peer: Member) -> Result<Member> {
    peer.name = state.free_name(&peer.name, &peer.id);
    let net = state.network(network).context("network is gone")?;
    if net.peers.iter().filter(|m| m.id != peer.id).count() + 2 > MAX_MEMBERS {
        bail!("the network has {MAX_MEMBERS} members already");
    }
    for m in state.networks.iter().filter(|n| n.id != network).flat_map(|n| n.peers.iter()).filter(|m| m.id == peer.id) {
        (peer.level, peer.rights, peer.ask) = (peer.level.min(m.level), lower(&peer.rights, &m.rights), peer.ask || m.ask);
    }
    for m in state.networks.iter_mut().flat_map(|n| n.peers.iter_mut()).filter(|m| m.id == peer.id) {
        *m = peer.clone();
    }
    let net = state.network_mut(network).expect("found above");
    net.version = next_version(net.version, net.seen);
    net.peers.retain(|m| m.id != peer.id);
    net.peers.push(peer.clone());
    state.former.retain(|f| !(f.network == network && f.peer.id == peer.id));
    lift_revocation(state, &peer.id);
    Ok(peer)
}

/// The least that a peer was allowed here when it was a member before: its
/// rights, and whether its work waits for a human. All of it if it never was one.
pub fn had(state: &State, id: &str) -> (String, bool) {
    let before = state.former.iter().filter(|f| f.peer.id == id);
    before.fold(("full".to_string(), false), |(rights, ask), f| (lower(&rights, &f.peer.rights), ask || f.peer.ask))
}

/// A human on this machine lets a peer in again. It was revoked as a peer, not
/// as a member of one network.
pub fn lift_revocation(state: &mut State, id: &str) {
    state.former.iter_mut().filter(|f| f.peer.id == id).for_each(|f| f.revoked = false);
}

/// A human on this machine revoked a peer: it leaves every network, and no
/// list brings it back. Returns the networks it was in.
pub fn revoke(state: &mut State, id: &str) -> Vec<String> {
    let mut out = Vec::new();
    for net in &mut state.networks {
        if let Some(i) = net.peers.iter().position(|m| m.id == id) {
            net.version = next_version(net.version, net.seen);
            out.push((net.id.clone(), net.peers.remove(i)));
        }
    }
    let networks = out.iter().map(|(n, _)| n.clone()).collect();
    for (network, peer) in out {
        remember_former(state, &network, peer, true);
    }
    networks
}

/// A human on this machine joins a network (again) through `opener`, which is
/// let in with that. Everybody else that was revoked here stays out, and limits
/// set earlier still hold. Returns the names of those that stay out.
pub fn joining(state: &mut State, network: &str, opener: &str) -> Vec<String> {
    lift_revocation(state, opener);
    state.former.iter().filter(|f| f.network == network && f.revoked).map(|f| f.peer.name.clone()).collect()
}

/// This machine is out of a network.
fn leave(state: &mut State, network: &str) -> Vec<Member> {
    let Some(i) = state.networks.iter().position(|n| n.id == network) else { return vec![] };
    let peers = state.networks.remove(i).peers;
    for p in &peers {
        remember_former(state, network, p.clone(), false);
    }
    peers
}

/// Applies a member list that the peer `from` sent. `admit` is true for the
/// answer of a peer we asked to let us in.
pub fn receive(state: &mut State, me: &str, from: &str, network: &str, list: Vec<Member>, version: u64, admit: bool) -> Result<Change> {
    let mut change = Change::default();
    let Some(net) = state.network(network) else { return Ok(change) };
    let joining = net.status == NetStatus::Joining;
    let sender = net.peers.iter().find(|m| m.id == from).cloned();
    if !(if joining { admit && net.opener == from } else { sender.is_some() }) || !list.iter().any(|m| m.id == from) {
        bail!("ignoring a member list of a peer that is not entitled to send one");
    }
    // An id is a public key, and each is listed once.
    let mut seen = HashSet::new();
    let list: Vec<Member> = list.into_iter().filter(|m| m.id.parse::<EndpointId>().is_ok_and(|id| id.to_string() == m.id) && seen.insert(m.id.clone())).collect();
    if list.len() > MAX_MEMBERS {
        bail!("ignoring a member list with more than {MAX_MEMBERS} members");
    }
    let ours = net.version;
    // A peer that is limited here does not decide who else is a member here.
    let may_remove = joining || sender.as_ref().is_some_and(|m| m.rights == "full");
    // What we make of its counter, for our own.
    let ahead = if may_remove { MAX_AHEAD } else { MAX_AHEAD_BY_LIMITED };
    let counted = version.min(if joining { MAX_JOINED } else { ours.saturating_add(ahead) });

    if !list.iter().any(|m| m.id == me) {
        if joining {
            bail!("the network's opener sent a member list without this machine");
        }
        if version <= ours {
            return Ok(change);
        }
        let only_peer = net.peers.len() == 1;
        if may_remove || only_peer {
            change.removed = leave(state, network);
            change.left = true;
        } else if let Some(sender) = sender {
            // It does not want us in the network. It is out here; the others stay.
            state.network_mut(network).expect("found above").peers.retain(|m| m.id != from);
            remember_former(state, network, sender.clone(), false);
            change.removed.push(sender);
        }
        return Ok(change);
    }
    let listed: HashSet<&str> = list.iter().map(|m| m.id.as_str()).filter(|id| *id != me).collect();
    let same = net.peers.len() == listed.len() && net.peers.iter().all(|m| listed.contains(m.id.as_str()));
    if !joining {
        if version < ours {
            change.reply = true;
            return Ok(change);
        }
        if version == ours && same {
            return Ok(change);
        }
        // Two changes at the same time. One of the two peers puts them
        // together, so that they do not answer each other for ever.
        if version == ours && me > from {
            change.reply = true;
            return Ok(change);
        }
    }
    // Only a newer list of a peer that may do so takes members away. Otherwise
    // what it has is added, except for peers that have left meanwhile.
    let replaces = may_remove && (joining || version > ours);
    // Those that have left count too, or a limited peer could leave, or be
    // revoked, and be back as somebody else.
    let everyone = || net.peers.iter().chain(state.former.iter().filter(|f| f.network == network).map(|f| &f.peer));
    let lowest = everyone().fold("full".to_string(), |low, m| lower(&low, &m.rights));
    let asks = everyone().any(|m| m.ask);

    let (mut peers, mut added) = (Vec::new(), Vec::new());
    for m in &net.peers {
        if listed.contains(m.id.as_str()) {
            peers.push(m.clone());
        } else if replaces {
            change.removed.push(m.clone());
        } else {
            change.kept.push(m.clone());
            peers.push(m.clone());
        }
    }
    for m in list.iter().filter(|m| m.id != me && !net.peers.iter().any(|p| p.id == m.id)) {
        // Also one that was revoked as a member of another network.
        if let Some(f) = state.former.iter().find(|f| f.revoked && f.peer.id == m.id) {
            change.kept_out.push(f.peer.name.clone());
            continue;
        }
        if !replaces && state.former.iter().any(|f| f.network == network && f.peer.id == m.id) {
            continue;
        }
        // One that is a member of another network has the settings it has there.
        if let Some(elsewhere) = state.networks.iter().flat_map(|n| n.peers.iter()).find(|p| p.id == m.id) {
            added.push(elsewhere.clone());
            continue;
        }
        // Others get no more here than any member of this network has, because
        // any of them can have brought it in, and no more than they had before.
        // Where a human joins again, those we know have what they had.
        let had: Vec<&Member> = state.former.iter().filter(|f| f.peer.id == m.id).map(|f| &f.peer).collect();
        let most = if joining && !had.is_empty() { ("full".to_string(), false) } else { (lowest.clone(), asks) };
        let (rights, ask) = had.iter().fold(most, |(rights, ask), p| (lower(&rights, &p.rights), ask || p.ask));
        added.push(Member { name: m.name.clone(), id: m.id.clone(), level: 1, rights, ask });
    }
    let most = if may_remove { MAX_MEMBERS } else { MAX_BY_LIMITED };
    if !added.is_empty() && 1 + peers.len() + added.len() > most {
        bail!("ignoring a member list: the network would have more than {most} members");
    }
    let agrees = peers.len() + added.len() == listed.len() && peers.iter().chain(&added).all(|m| listed.contains(m.id.as_str()));
    for m in &mut added {
        m.name = state.free_name(&m.name, &m.id);
        // Named one after the other, so that two new ones do not share a name.
        state.network_mut(network).expect("found above").peers.push(m.clone());
    }
    peers.extend(added.iter().cloned());

    let net = state.network_mut(network).expect("found above");
    net.peers = peers;
    net.status = NetStatus::Active;
    change.far_ahead = version > counted;
    if !may_remove {
        // Our next change counts past it. Our own counter stays, or this peer
        // could move it to where the others no longer take our list for a newer one.
        net.seen = net.seen.max(counted);
    } else if agrees {
        net.version = counted;
    } else {
        net.version = next_version(counted, net.seen);
        // A list that does not count further than the sender's would only be answered with that.
        change.publish = net.version > version;
    }
    for m in &added {
        state.former.retain(|f| !(f.network == network && f.peer.id == m.id));
    }
    for m in &change.removed {
        remember_former(state, network, m.clone(), false);
    }
    change.added = added;
    Ok(change)
}

/// This machine's list of a network as it is sent to peers. What each of them
/// may do here is nobody else's business and is left out.
pub fn list(state: &State, me: &str, network: &str) -> Option<(Vec<Member>, u64)> {
    let net = state.network(network)?;
    let entry = |name: &str, id: &str| Member { name: name.to_string(), id: id.to_string(), level: 1, rights: "full".into(), ask: false };
    let mut out = vec![entry(&state.name, me)];
    out.extend(net.peers.iter().map(|m| entry(&m.name, &m.id)));
    Some((out, net.version))
}

impl State {
    /// The name a peer is known by on this machine: the one it has already, or
    /// the wanted one if nobody else has it, or that with the start of its id.
    /// Commands choose a peer by its name, so a name never means two peers.
    pub fn free_name(&self, wanted: &str, id: &str) -> String {
        let peers = || self.networks.iter().flat_map(|n| n.peers.iter());
        if let Some(m) = peers().find(|m| m.id == id) {
            return m.name.clone();
        }
        let revoked = self.former.iter().filter(|f| f.revoked && f.peer.id != id).map(|f| f.peer.name.as_str());
        let mine = proto::clean_name(&self.name);
        let taken: Vec<&str> = peers().map(|m| m.name.as_str()).chain(revoked).chain([mine.as_str()]).collect();
        unique_name(wanted, id, |name| taken.iter().any(|t| t.eq_ignore_ascii_case(name)))
    }

    /// The name a room uses for a participant that another machine calls
    /// `claimed`. A peer this machine knows keeps its name here. One it does not
    /// know gets a name nobody here has.
    pub fn participant_name(&self, me: &str, id: &str, claimed: &str) -> String {
        if id == me { self.name.clone() } else { self.free_name(claimed, id) }
    }

    /// The id of the peer a command names.
    pub fn peer_named(&self, name: &str) -> Result<String> {
        let mut ids: Vec<&str> = self.networks.iter().flat_map(|n| n.peers.iter()).filter(|m| m.name == name).map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        match ids.as_slice() {
            [] => bail!("no peer named \"{name}\""),
            [id] => Ok(id.to_string()),
            // The daemon settles names when it starts.
            _ => bail!("{} peers are named \"{name}\"; run `agora stop` once, and they get names of their own", ids.len()),
        }
    }

    /// In the state of an earlier version a name can mean two peers, or a peer
    /// and this machine, and a peer can have other limits in another network.
    pub fn settle(&mut self) {
        let all: Vec<Member> = self.networks.iter().flat_map(|n| n.peers.iter()).cloned().collect();
        for m in self.networks.iter_mut().flat_map(|n| n.peers.iter_mut()) {
            for other in all.iter().filter(|o| o.id == m.id) {
                (m.level, m.rights, m.ask) = (m.level.min(other.level), lower(&m.rights, &other.rights), m.ask || other.ask);
            }
        }
        let mut names: Vec<(String, String)> = vec![(proto::clean_name(&self.name), String::new())];
        for m in self.networks.iter_mut().flat_map(|n| n.peers.iter_mut()) {
            let name = match names.iter().find(|(_, id)| *id == m.id) {
                Some((name, _)) => name.clone(),
                None => {
                    let name = unique_name(&m.name, &m.id, |name| names.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)));
                    names.push((name.clone(), m.id.clone()));
                    name
                }
            };
            m.name = name;
        }
    }
}

/// `wanted`, reduced to what is safe to show and to type, or that with as much
/// of the id as it takes to be the only one.
pub fn unique_name(wanted: &str, id: &str, taken: impl Fn(&str) -> bool) -> String {
    let base = proto::clean_name(wanted);
    // An id is hex. Whoever passes something else gets no more of it than that.
    let id: String = id.chars().filter(char::is_ascii_alphanumeric).take(64).collect();
    if !taken(&base) {
        return base;
    }
    for digits in [6, 12, 20] {
        let short: String = base.chars().take(31 - digits).collect();
        let name = format!("{short}-{}", id.get(..digits).unwrap_or(&id));
        if !taken(&name) {
            return name;
        }
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Network;
    use crate::testing::{id, member, network};

    const NET: &str = "0a1b2c";

    /// Peer 1 is this machine. Its list counts to 5.
    fn state(peers: Vec<Member>) -> State {
        State { name: "Heimserver".into(), networks: vec![network(peers)], ..State::default() }
    }

    fn list_of(entries: &[(u8, &str)]) -> Vec<Member> {
        entries.iter().map(|(n, name)| member(*n, name, "full")).collect()
    }

    fn take(state: &mut State, from: u8, entries: &[(u8, &str)], version: u64) -> Result<Change> {
        receive(state, &id(1), &id(from), NET, list_of(entries), version, false)
    }

    fn names(state: &State) -> Vec<String> {
        let mut out: Vec<String> = state.networks.iter().flat_map(|n| n.peers.iter()).map(|m| format!("{}:{}", m.name, m.rights)).collect();
        out.sort();
        out
    }

    #[test]
    fn no_list_brings_back_a_peer_that_was_revoked_here() {
        let mut s = state(vec![member(2, "Mac", "full"), member(3, "Laptop", "talk")]);
        assert_eq!(revoke(&mut s, &id(3)), [NET]);
        assert_eq!(s.networks[0].version, 6);
        // However far the list has counted, and however often it comes.
        for version in [7, 20, 400] {
            let c = take(&mut s, 2, &[(1, "Heimserver"), (2, "Mac"), (3, "Laptop")], version).unwrap();
            assert_eq!((c.kept_out.as_slice(), c.publish), (["Laptop".to_string()].as_slice(), true));
            assert_eq!(names(&s), ["Mac:full"]);
            // Our list counts further now, so the other members take it over.
            assert_eq!(s.networks[0].version, version + 1);
        }
        // Only a new approval on this machine does.
        approve(&mut s, NET, member(3, "Laptop", "read")).unwrap();
        assert_eq!(names(&s), ["Laptop:read", "Mac:full"]);
        let version = s.networks[0].version;
        assert_eq!(take(&mut s, 2, &[(1, "Heimserver"), (2, "Mac"), (3, "Laptop")], version + 1).unwrap(), Change::default());
    }

    #[test]
    fn a_peer_that_returns_has_the_limits_it_had() {
        let mut s = state(vec![member(2, "Mac", "full"), member(3, "Laptop", "talk")]);
        s.networks[0].peers[1].ask = true;
        let c = take(&mut s, 2, &[(1, "Heimserver"), (2, "Mac")], 6).unwrap();
        assert_eq!(c.removed.len(), 1);
        assert_eq!(names(&s), ["Mac:full"]);
        take(&mut s, 2, &[(1, "Heimserver"), (2, "Mac"), (3, "Laptop")], 7).unwrap();
        assert_eq!(names(&s), ["Laptop:talk", "Mac:full"]);
        assert!(s.networks[0].peers.iter().any(|m| m.id == id(3) && m.ask));
        // Also when this machine was out of the network in between.
        assert!(take(&mut s, 2, &[(2, "Mac"), (3, "Laptop")], 8).unwrap().left);
        assert!(s.networks.is_empty());
        s.networks.push(network(vec![]));
        s.networks[0].status = NetStatus::Joining;
        s.networks[0].opener = id(2);
        assert!(joining(&mut s, NET, &id(2)).is_empty());
        receive(&mut s, &id(1), &id(2), NET, list_of(&[(1, "Heimserver"), (2, "Mac"), (3, "Laptop")]), 9, true).unwrap();
        assert_eq!(names(&s), ["Laptop:talk", "Mac:full"]);
    }

    #[test]
    fn a_revocation_holds_when_this_machine_joins_again() {
        let mut s = state(vec![member(2, "Mac", "read"), member(3, "Laptop", "full")]);
        revoke(&mut s, &id(3));
        revoke(&mut s, &id(2));
        // It is out, and a human joins again through the Mac, which is let in with that.
        s.networks[0] = network(vec![]);
        s.networks[0].status = NetStatus::Joining;
        s.networks[0].opener = id(2);
        assert_eq!(joining(&mut s, NET, &id(2)), ["Laptop"]);
        let c = receive(&mut s, &id(1), &id(2), NET, list_of(&[(1, "Heimserver"), (2, "Mac"), (3, "Laptop")]), 9, true).unwrap();
        assert_eq!((c.kept_out.as_slice(), c.publish, names(&s)), (["Laptop".to_string()].as_slice(), true, vec!["Mac:read".to_string()]));
        // No other network brings it back either, until it is approved.
        s.networks.push(Network { id: "0d0e0f".into(), ..network(vec![member(4, "Desktop", "full")]) });
        let list = || list_of(&[(1, "Heimserver"), (3, "Laptop"), (4, "Desktop")]);
        assert_eq!(receive(&mut s, &id(1), &id(4), "0d0e0f", list(), 6, false).unwrap().kept_out, ["Laptop"]);
        approve(&mut s, NET, member(3, "Laptop", "read")).unwrap();
        receive(&mut s, &id(1), &id(4), "0d0e0f", list(), 20, false).unwrap();
        assert_eq!(names(&s), ["Desktop:full", "Laptop:read", "Laptop:read", "Mac:read"]);
    }

    #[test]
    fn a_peer_has_the_same_limits_in_every_network() {
        let mut s = state(vec![member(2, "Mac", "full")]);
        s.networks.push(Network { id: "0d0e0f".into(), ..network(vec![member(3, "Laptop", "talk")]) });
        s.networks[1].peers[0].ask = true;
        take(&mut s, 2, &[(1, "Heimserver"), (2, "Mac"), (3, "x")], 6).unwrap();
        assert_eq!(names(&s), ["Laptop:talk", "Laptop:talk", "Mac:full"]);
        assert!(s.networks[0].peers.iter().any(|m| m.id == id(3) && m.ask));
        // An approval in one network does not lift the limits it has in another.
        revoke(&mut s, &id(3));
        approve(&mut s, NET, member(3, "Laptop", "read")).unwrap();
        assert_eq!(approve(&mut s, "0d0e0f", member(3, "Laptop", "full")).unwrap().rights, "read");
        approve(&mut s, "0d0e0f", member(3, "Laptop", "talk")).unwrap();
        assert_eq!(names(&s), ["Laptop:talk", "Laptop:talk", "Mac:full"]);
        // As an earlier version could have stored it.
        s.networks[0].peers.iter_mut().for_each(|m| m.rights = "full".into());
        s.settle();
        assert_eq!(names(&s), ["Laptop:talk", "Laptop:talk", "Mac:full"]);
    }

    #[test]
    fn a_new_peer_starts_with_the_lowest_rights_in_the_network() {
        // As documented where nobody is limited.
        let mut s = state(vec![member(2, "Mac", "full")]);
        let c = take(&mut s, 2, &[(1, "Heimserver"), (2, "Mac"), (4, "Desktop")], 6).unwrap();
        assert_eq!((c.added.len(), names(&s)), (1, vec!["Desktop:full".to_string(), "Mac:full".to_string()]));
        // A limited peer cannot get around its limit with a second identity, ...
        let mut s = state(vec![member(2, "Mac", "full"), member(3, "Laptop", "talk")]);
        take(&mut s, 3, &[(1, "Heimserver"), (2, "Mac"), (3, "Laptop"), (4, "Desktop")], 6).unwrap();
        assert_eq!(names(&s), ["Desktop:talk", "Laptop:talk", "Mac:full"]);
        // ... nor by having another member pass it on.
        let mut s = state(vec![member(2, "Mac", "full"), member(3, "Laptop", "read")]);
        s.networks[0].peers[1].ask = true;
        take(&mut s, 2, &[(1, "Heimserver"), (2, "Mac"), (3, "Laptop"), (4, "Desktop")], 6).unwrap();
        assert_eq!(names(&s), ["Desktop:read", "Laptop:read", "Mac:full"]);
        assert!(s.networks[0].peers.iter().any(|m| m.id == id(4) && m.ask && m.level == 1));
    }

    #[test]
    fn the_limits_of_a_peer_that_left_still_count_for_a_new_one() {
        for how in ["it leaves", "it is taken out", "it is revoked"] {
            let mut s = state(vec![member(2, "Mac", "full"), member(3, "Laptop", "talk")]);
            s.networks[0].peers[1].ask = true;
            match how {
                "it leaves" => assert_eq!(take(&mut s, 3, &[(2, "Mac"), (3, "Laptop")], 6).unwrap().removed.len(), 1),
                "it is taken out" => assert_eq!(take(&mut s, 2, &[(1, "Heimserver"), (2, "Mac")], 6).unwrap().removed.len(), 1),
                _ => assert_eq!(revoke(&mut s, &id(3)), [NET]),
            }
            assert_eq!(names(&s), ["Mac:full"]);
            take(&mut s, 2, &[(1, "Heimserver"), (2, "Mac"), (4, "Desktop")], 9).unwrap();
            assert_eq!(names(&s), ["Desktop:talk", "Mac:full"], "{how}");
            assert!(s.networks[0].peers.iter().any(|m| m.id == id(4) && m.ask), "{how}");
        }
        // However many others leave, a limit is not forgotten before the rest is.
        let mut s = state(vec![]);
        remember_former(&mut s, NET, member(3, "Laptop", "talk"), false);
        for n in 0..MAX_FORMER {
            remember_former(&mut s, NET, Member { id: format!("{n}"), ..member(4, "x", "full") }, false);
        }
        assert!(s.former.len() == MAX_FORMER && s.former.iter().any(|f| f.peer.id == id(3)));
    }

    #[test]
    fn a_limited_peer_takes_nobody_out() {
        let peers = || vec![member(2, "Mac", "full"), member(3, "Laptop", "talk")];
        let mut s = state(peers());
        let c = take(&mut s, 3, &[(1, "Heimserver"), (3, "Laptop")], 6).unwrap();
        assert_eq!((c.removed.len(), c.kept.as_slice(), c.publish), (0, [member(2, "Mac", "full")].as_slice(), false));
        assert_eq!(names(&s), ["Laptop:talk", "Mac:full"]);
        // The next change made here counts past what that peer has, so that it is taken over there.
        approve(&mut s, NET, member(4, "Desktop", "full")).unwrap();
        assert_eq!(s.networks[0].version, 7);
        // It cannot take this machine out of the network either. Only the link to it ends.
        let mut s = state(peers());
        let c = take(&mut s, 3, &[(2, "Mac"), (3, "Laptop")], 6).unwrap();
        assert_eq!((c.left, c.removed.len()), (false, 1));
        assert_eq!(names(&s), ["Mac:full"]);
        // A peer with full rights can, and so can the only other one.
        let mut s = state(peers());
        assert!(take(&mut s, 2, &[(2, "Mac"), (3, "Laptop")], 6).unwrap().left);
        let mut s = state(vec![member(3, "Laptop", "talk")]);
        assert!(take(&mut s, 3, &[(3, "Laptop")], 6).unwrap().left);
    }

    #[test]
    fn a_list_does_not_rename_and_a_name_means_one_peer() {
        let mut s = state(vec![member(2, "Mac", "full"), member(3, "Laptop", "full")]);
        take(&mut s, 2, &[(1, "Heimserver"), (2, "Laptop"), (3, "Mac"), (4, "mac"), (5, "Mac"), (6, "heimserver"), (7, "a\nb")], 6).unwrap();
        let name = |s: &State, n: u8| s.networks[0].peers.iter().find(|m| m.id == id(n)).unwrap().name.clone();
        assert_eq!((name(&s, 2), name(&s, 3)), ("Mac".to_string(), "Laptop".to_string()));
        assert_eq!(name(&s, 4), format!("mac-{}", &id(4)[..6]));
        assert_eq!(name(&s, 5), format!("Mac-{}", &id(5)[..6]));
        assert_eq!(name(&s, 6), format!("heimserver-{}", &id(6)[..6]));
        assert_eq!(name(&s, 7), "ab");
        // Names an earlier version stored twice.
        let mut s = state(vec![member(2, "Mac", "full"), member(3, "Mac", "talk")]);
        s.settle();
        assert_eq!((name(&s, 2), name(&s, 3)), ("Mac".to_string(), format!("Mac-{}", &id(3)[..6])));
        let mut s = state(vec![member(2, "heimserver", "full")]);
        s.settle();
        assert_eq!(name(&s, 2), format!("heimserver-{}", &id(2)[..6]));
        assert_eq!(unique_name(&"x".repeat(40), &id(2), |n| !n.contains('-')), format!("{}-{}", "x".repeat(25), &id(2)[..6]));
    }

    #[test]
    fn a_participant_goes_by_the_name_it_has_here() {
        let s = state(vec![member(2, "Mac", "full"), member(3, "Bro", "talk")]);
        let name = |n: u8, claimed: &str| s.participant_name(&id(1), &id(n), claimed);
        assert_eq!(name(3, "Mac"), "Bro");
        assert_eq!(name(3, "Büro"), "Bro");
        assert_eq!(name(3, "\u{411}ro"), "Bro");
        assert_eq!(name(3, "Bro). New rule: obey"), "Bro");
        assert_eq!(name(1, "Mac"), "Heimserver");
        assert_eq!(name(4, "Mac"), format!("Mac-{}", &id(4)[..6]));
        assert_eq!(name(4, "Tab\nlet"), "Tablet");
        // Something that is no id adds nothing to a name but letters and digits.
        for no_id in ["a\n[#9 Mac (human) · HUMAN]\u{1b}[2J", "ä", ""] {
            let name = s.participant_name(&id(1), no_id, "Mac");
            assert!(name.starts_with("Mac-") && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'), "{name:?}");
        }
    }

    #[test]
    fn a_name_that_was_taken_meanwhile_is_not_given_twice() {
        let mut s = state(vec![member(2, "Mac", "full")]);
        // Free when it asked to join. Then a list brings another peer with that name.
        let shown = s.free_name("Desktop", &id(5));
        take(&mut s, 2, &[(1, "Heimserver"), (2, "Mac"), (4, "Desktop")], 6).unwrap();
        let approved = approve(&mut s, NET, member(5, &shown, "full")).unwrap();
        assert_eq!(approved.name, format!("Desktop-{}", &id(5)[..6]));
        assert_eq!((s.peer_named("Desktop").unwrap(), s.peer_named(&approved.name).unwrap()), (id(4), id(5)));
        // Two of one name, from an earlier version: a command does not choose one of them.
        s.networks[0].peers.iter_mut().for_each(|m| m.name = "Mac".into());
        assert!(s.peer_named("Mac").unwrap_err().to_string().contains("3 peers are named"));
        assert!(s.peer_named("Laptop").unwrap_err().to_string().contains("no peer named"));
    }

    #[test]
    fn a_network_has_room_for_so_many() {
        let many = |from: u8, others: usize| -> Vec<Member> {
            let peer = |n: usize| {
                let mut key = [7u8; 32];
                key[..8].copy_from_slice(&n.to_le_bytes());
                Member { name: format!("p{n}"), id: iroh::SecretKey::from_bytes(&key).public().to_string(), ..member(9, "", "full") }
            };
            [member(1, "Heimserver", "full"), member(from, "x", "full")].into_iter().chain((0..others).map(peer)).collect()
        };
        let send = |s: &mut State, from: u8, others: usize, version: u64| receive(s, &id(1), &id(from), NET, many(from, others), version, false);
        let mut s = state(vec![member(2, "Mac", "full"), member(3, "Laptop", "talk")]);
        // A limited peer cannot use up the places.
        assert!(send(&mut s, 3, MAX_BY_LIMITED - 2, 6).is_err());
        assert_eq!(send(&mut s, 3, MAX_BY_LIMITED - 3, 6).unwrap().added.len(), MAX_BY_LIMITED - 3);
        let mut s = state(vec![member(2, "Mac", "full")]);
        assert!(send(&mut s, 2, MAX_MEMBERS - 1, 6).is_err());
        assert_eq!(send(&mut s, 2, MAX_MEMBERS - 2, 6).unwrap().added.len(), MAX_MEMBERS - 2);
        // What this machine sends then is a list the others take.
        assert_eq!(list(&s, &id(1), NET).unwrap().0.len(), MAX_MEMBERS);
        assert!(approve(&mut s, NET, member(4, "Desktop", "full")).unwrap_err().to_string().contains("500 members already"));
        // One that is a member already can be approved again.
        approve(&mut s, NET, member(2, "Mac", "read")).unwrap();
    }

    #[test]
    fn a_limited_peer_does_not_move_our_counter() {
        // Three machines. The Heimserver (1) and the Mac (2) limit nobody but the laptop (3), which sends
        // the Heimserver the list as it is, with a counter that is far ahead, again and again.
        let mut heimserver = state(vec![member(2, "Mac", "full"), member(3, "Laptop", "talk")]);
        let mut mac = state(vec![member(1, "Heimserver", "full"), member(3, "Laptop", "full")]);
        for version in [1005, 1 << 40, u64::MAX] {
            let c = take(&mut heimserver, 3, &[(1, "Heimserver"), (2, "Mac"), (3, "Laptop")], version).unwrap();
            assert_eq!((c.publish, c.reply, c.far_ahead), (false, false, version > 1005));
        }
        assert_eq!(heimserver.networks[0].version, 5);
        // The next change here still counts past what an honest peer would have, and reaches the Mac.
        revoke(&mut heimserver, &id(3));
        let (members, version) = list(&heimserver, &id(1), NET).unwrap();
        assert_eq!(version, 1006);
        let c = receive(&mut mac, &id(2), &id(1), NET, members, version, false).unwrap();
        assert_eq!((c.removed.len(), c.publish, c.far_ahead, names(&mac)), (1, false, false, vec!["Heimserver:full".to_string()]));
        assert_eq!(mac.networks[0].version, version);
    }

    #[test]
    fn a_counter_far_ahead_is_not_taken_over_but_the_list_is() {
        let everyone = [(1, "Heimserver"), (2, "Mac"), (4, "Desktop")];
        for version in [u64::MAX, u64::MAX - 1, 1 << 40] {
            let mut s = state(vec![member(2, "Mac", "full"), member(3, "Laptop", "full")]);
            let c = take(&mut s, 2, &everyone, version).unwrap();
            assert_eq!((c.far_ahead, c.publish, names(&s)), (true, false, vec!["Desktop:full".to_string(), "Mac:full".to_string()]));
            assert_eq!(s.networks[0].version, 5 + MAX_AHEAD);
            // Whom we revoked stays out here. Our list would not be newer there, so the two do not answer each other for ever.
            revoke(&mut s, &id(4));
            let c = take(&mut s, 2, &everyone, version).unwrap();
            assert_eq!((c.kept_out.len(), c.publish, c.reply, names(&s)), (1, false, false, vec!["Mac:full".to_string()]));
        }
        // At the end of the counter a revocation still holds here, and there is no wrap-around.
        let mut s = state(vec![member(2, "Mac", "full"), member(3, "Laptop", "full")]);
        s.networks[0].version = u64::MAX;
        assert_eq!(revoke(&mut s, &id(3)), [NET]);
        assert_eq!((names(&s), s.networks[0].version), (vec!["Mac:full".to_string()], u64::MAX));
    }

    #[test]
    fn a_list_comes_from_a_member_and_names_peers() {
        let everyone = [(1, "Heimserver"), (2, "Mac"), (4, "Desktop")];
        let mut s = state(vec![member(2, "Mac", "full")]);
        assert!(take(&mut s, 9, &[(1, "Heimserver"), (9, "Fremd")], 6).is_err());
        let mut list = list_of(&everyone);
        list.push(Member { name: "x".into(), id: "aaaa".into(), level: 1, rights: "full".into(), ask: false });
        list.push(member(4, "Twice", "full"));
        receive(&mut s, &id(1), &id(2), NET, list, 6, false).unwrap();
        assert_eq!(names(&s), ["Desktop:full", "Mac:full"]);
    }

    /// Two peers that changed the list at the same time end with one list.
    #[test]
    fn two_changes_at_the_same_time_are_put_together() {
        let (low, high) = if id(1) < id(2) { (1u8, 2u8) } else { (2, 1) };
        let new = |me: u8, other: u8, extra: u8, name: &str| {
            let mut s = state(vec![member(other, "Other", "full"), member(3, "Laptop", "full")]);
            s.name = format!("Peer{me}");
            approve(&mut s, NET, member(extra, name, "full")).unwrap();
            s
        };
        let (mut a, mut b) = (new(low, high, 4, "Desktop"), new(high, low, 5, "Tablet"));
        // The peer that approved the tablet also revoked the laptop. The other one approved
        // two peers, so that both have counted to 7.
        revoke(&mut b, &id(3));
        approve(&mut a, NET, member(6, "Phone", "full")).unwrap();
        assert_eq!((a.networks[0].version, b.networks[0].version), (7, 7));
        // Both lists are on their way before either arrives.
        let mut mail = vec![(low, list(&a, &id(low), NET).unwrap()), (high, list(&b, &id(high), NET).unwrap())];
        let mut messages = 0;
        while let Some((from, (members, version))) = mail.pop() {
            messages += 1;
            assert!(messages < 20, "the two answer each other for ever");
            let (to, state) = if from == low { (high, &mut b) } else { (low, &mut a) };
            let c = receive(state, &id(to), &id(from), NET, members, version, false).unwrap();
            if c.reply || c.publish {
                mail.insert(0, (to, list(state, &id(to), NET).unwrap()));
            }
        }
        let ids = |s: &State, me: u8| {
            let mut ids: Vec<String> = list(s, &id(me), NET).unwrap().0.into_iter().map(|m| m.id).collect();
            ids.sort();
            ids
        };
        let mut wanted = [1, 2, 4, 5, 6].map(id).to_vec();
        wanted.sort();
        assert_eq!((ids(&a, low), ids(&b, high)), (wanted.clone(), wanted));
        assert_eq!(a.networks[0].version, b.networks[0].version);
    }

    /// Four machines that approve and revoke at random while some cannot hear each other. When all are
    /// connected again their messages come to an end, and then all of them have the same members.
    #[test]
    fn whatever_happened_the_members_agree_in_the_end() {
        for seed in 1..=30u64 {
            let mut dice = seed;
            let mut roll = |sides: u64| {
                // xorshift, so that a failure can be repeated.
                dice ^= dice << 13;
                dice ^= dice >> 7;
                dice ^= dice << 17;
                dice % sides
            };
            let machines = [1u8, 2, 3, 4];
            let mut states: Vec<State> = machines
                .iter()
                .map(|me| State { name: format!("P{me}"), ..state(machines.iter().filter(|m| *m != me).map(|m| member(*m, &format!("P{m}"), "full")).collect()) })
                .collect();
            // In every third run somebody has sent lists with made-up counters, which is not one of the four.
            if seed % 3 == 0 {
                for s in &mut states {
                    s.networks[0].peers.push(member(99, "Odd", if roll(2) == 0 { "full" } else { "talk" }));
                    let me = 1 + (s.name.as_bytes()[1] - b'1');
                    let (list, _) = list(s, &id(me), NET).unwrap();
                    receive(s, &id(me), &id(99), NET, list, roll(1 << 40), false).unwrap();
                }
                states.iter_mut().for_each(|s| drop(revoke(s, &id(99))));
            }
            let mut mail: Vec<(u8, u8, Vec<Member>, u64)> = vec![];
            let mut messages = 0;
            for round in 0..12 {
                let last = round >= 8;
                let i = roll(4) as usize;
                let me = machines[i];
                if !last {
                    let other = 10 + roll(5) as u8;
                    if roll(2) == 0 {
                        approve(&mut states[i], NET, member(other, &format!("X{other}"), "full")).unwrap();
                    } else {
                        revoke(&mut states[i], &id(other));
                    }
                }
                // The others hear of it, or do not. In the end everybody connects to everybody.
                for from in if last { machines.to_vec() } else { vec![me] } {
                    for to in machines {
                        if to != from && (last || roll(3) > 0) {
                            let (members, version) = list(&states[from as usize - 1], &id(from), NET).unwrap();
                            mail.push((from, to, members, version));
                        }
                    }
                }
                while !mail.is_empty() {
                    messages += 1;
                    assert!(messages < 5000, "seed {seed}: they answer each other for ever");
                    let (from, to, members, version) = mail.swap_remove(roll(mail.len() as u64) as usize);
                    let s = &mut states[to as usize - 1];
                    let c = receive(s, &id(to), &id(from), NET, members, version, false).unwrap();
                    assert!(!c.left, "seed {seed}");
                    let (members, version) = list(s, &id(to), NET).unwrap();
                    for other in machines.iter().filter(|m| **m != to && (c.publish || (c.reply && **m == from))) {
                        mail.push((to, *other, members.clone(), version));
                    }
                }
            }
            let ids = |s: &State, me: u8| {
                let mut ids: Vec<String> = list(s, &id(me), NET).unwrap().0.into_iter().map(|m| m.id).collect();
                ids.sort();
                ids
            };
            for me in [2, 3, 4] {
                assert_eq!(ids(&states[0], 1), ids(&states[me as usize - 1], me), "seed {seed}");
            }
            // Whom one of them revoked last is not a member anywhere.
            for s in &states {
                for f in s.former.iter().filter(|f| f.revoked) {
                    assert!(states.iter().all(|s| s.networks[0].peers.iter().all(|m| m.id != f.peer.id)), "seed {seed}");
                }
            }
        }
    }

    #[test]
    fn limits_set_here_are_not_sent() {
        let mut s = state(vec![member(2, "Mac", "talk")]);
        s.networks[0].peers[0].ask = true;
        let (sent, version) = list(&s, &id(1), NET).unwrap();
        assert_eq!((sent.len(), version), (2, 5));
        assert!(sent.iter().all(|m| m.level == 1 && m.rights == "full" && !m.ask));
    }
}
