//! Who is a member of a network, and what a member list from a peer may change.
//!
//! Every member may approve and revoke, and lists travel from peer to peer with
//! a counter. What each peer may do on this machine is decided here only, and
//! so are three things no list can change: a revocation made on this machine,
//! the name a peer is known by, and the limits set for it.

use std::collections::HashSet;

use anyhow::{Result, anyhow, bail};
use iroh::EndpointId;

use crate::proto::{self, Member};
use crate::state::{Former, NetStatus, State};

/// More members than this are not taken from a list.
const MAX_MEMBERS: usize = 500;
/// How far ahead of ours a list's counter may be. It goes up by one with every
/// change, so a list that is further ahead was not counted.
const MAX_AHEAD: u64 = 1000;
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
    pub kept: Vec<String>,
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
fn next_version(version: u64, seen: u64) -> Result<u64> {
    version.max(seen).checked_add(1).ok_or_else(|| anyhow!("the counter of the member list is exhausted; open a new network"))
}

/// Takes a peer out of a network and remembers what it was allowed here.
fn remember_former(state: &mut State, network: &str, peer: Member, revoked: bool) {
    let was_revoked = state.former.iter().any(|f| f.network == network && f.peer.id == peer.id && f.revoked);
    state.former.retain(|f| !(f.network == network && f.peer.id == peer.id));
    state.former.push(Former { network: network.to_string(), peer, revoked: revoked || was_revoked });
    let over = state.former.iter().filter(|f| !f.revoked).count().saturating_sub(MAX_FORMER);
    let mut dropped = 0;
    state.former.retain(|f| {
        let drop = !f.revoked && dropped < over;
        dropped += drop as usize;
        !drop
    });
}

/// A human on this machine approved a peer: it is a member with these settings,
/// whatever was decided about it before.
pub fn approve(state: &mut State, network: &str, peer: Member) -> Result<()> {
    let net = state.network_mut(network).ok_or_else(|| anyhow!("network is gone"))?;
    net.version = next_version(net.version, net.seen)?;
    net.peers.retain(|m| m.id != peer.id);
    let id = peer.id.clone();
    net.peers.push(peer);
    state.former.retain(|f| !(f.network == network && f.peer.id == id));
    Ok(())
}

/// A human on this machine revoked a peer: it leaves every network, and no
/// list brings it back. Returns the networks it was in.
pub fn revoke(state: &mut State, id: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for net in state.networks.iter_mut().filter(|n| n.peers.iter().any(|m| m.id == id)) {
        net.version = next_version(net.version, net.seen)?;
        let i = net.peers.iter().position(|m| m.id == id).expect("filtered for it");
        out.push((net.id.clone(), net.peers.remove(i)));
    }
    let networks = out.iter().map(|(n, _)| n.clone()).collect();
    for (network, peer) in out {
        remember_former(state, &network, peer, true);
    }
    Ok(networks)
}

/// A human on this machine joins a network (again): its members are taken as
/// they are, but limits set for them earlier still hold.
pub fn joining(state: &mut State, network: &str) {
    state.former.iter_mut().filter(|f| f.network == network).for_each(|f| f.revoked = false);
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
    let ahead = if joining { MAX_JOINED } else { net.version.saturating_add(MAX_AHEAD) };
    if version > ahead {
        bail!("ignoring a member list whose counter is too far ahead of ours ({version}, ours is {})", net.version);
    }
    let ours = net.version;
    // A peer that is limited here does not decide who else is a member here.
    let may_remove = joining || sender.as_ref().is_some_and(|m| m.rights == "full");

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
    let former = |id: &str| state.former.iter().find(|f| f.network == network && f.peer.id == id);
    let lowest = net.peers.iter().fold("full".to_string(), |low, m| lower(&low, &m.rights));
    let asks = net.peers.iter().any(|m| m.ask);

    let (mut peers, mut added) = (Vec::new(), Vec::new());
    for m in &net.peers {
        if listed.contains(m.id.as_str()) {
            peers.push(m.clone());
        } else if replaces {
            change.removed.push(m.clone());
        } else {
            change.kept.push(m.name.clone());
            peers.push(m.clone());
        }
    }
    for m in list.iter().filter(|m| m.id != me && !net.peers.iter().any(|p| p.id == m.id)) {
        let before = former(&m.id);
        if before.is_some_and(|f| f.revoked || !replaces) {
            if before.is_some_and(|f| f.revoked) {
                change.kept_out.push(before.map(|f| f.peer.name.clone()).unwrap_or_default());
            }
            continue;
        }
        // It gets no more here than any member of this network has, because any
        // of them can have brought it in, and no more than it had before.
        let rights = before.map_or(lowest.clone(), |f| lower(&lowest, &f.peer.rights));
        added.push(Member { name: m.name.clone(), id: m.id.clone(), level: 1, rights, ask: asks || before.is_some_and(|f| f.peer.ask) });
    }
    if peers.len() + added.len() > MAX_MEMBERS {
        bail!("ignoring a member list: the network would have more than {MAX_MEMBERS} members");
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
    if agrees {
        net.version = version;
    } else if may_remove {
        net.version = next_version(version, net.seen)?;
        change.publish = true;
    } else {
        net.seen = net.seen.max(version);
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
        if id == me {
            return self.name.clone();
        }
        let known = self.networks.iter().flat_map(|n| n.peers.iter()).find(|m| m.id == id);
        // A name may have letters that `clean_name` leaves out. The others in
        // the room see it with them, and a split of the work goes by the name.
        let same = |name: &str| claimed.chars().count() <= 32 && claimed.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')) && proto::clean_name(claimed) == name;
        match known {
            Some(m) if same(&m.name) => claimed.to_string(),
            Some(m) => m.name.clone(),
            None => self.free_name(claimed, id),
        }
    }

    /// Names in the state of an earlier version can mean two peers.
    pub fn settle_names(&mut self) {
        let mut names: Vec<(String, String)> = Vec::new();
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
    if !taken(&base) {
        return base;
    }
    for digits in [6, 12, 20] {
        let short: String = base.chars().take(31 - digits).collect();
        let name = format!("{short}-{}", id.get(..digits).unwrap_or(id));
        if !taken(&name) {
            return name;
        }
    }
    id.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(revoke(&mut s, &id(3)).unwrap(), [NET]);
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
        joining(&mut s, NET);
        receive(&mut s, &id(1), &id(2), NET, list_of(&[(1, "Heimserver"), (2, "Mac"), (3, "Laptop")]), 9, true).unwrap();
        assert_eq!(names(&s), ["Laptop:talk", "Mac:full"]);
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
    fn a_limited_peer_takes_nobody_out() {
        let peers = || vec![member(2, "Mac", "full"), member(3, "Laptop", "talk")];
        let mut s = state(peers());
        let c = take(&mut s, 3, &[(1, "Heimserver"), (3, "Laptop")], 6).unwrap();
        assert_eq!((c.removed.len(), c.kept.as_slice(), c.publish), (0, ["Mac".to_string()].as_slice(), false));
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
        s.settle_names();
        assert_eq!((name(&s, 2), name(&s, 3)), ("Mac".to_string(), format!("Mac-{}", &id(3)[..6])));
        assert_eq!(unique_name(&"x".repeat(40), &id(2), |n| !n.contains('-')), format!("{}-{}", "x".repeat(25), &id(2)[..6]));
    }

    #[test]
    fn a_participant_goes_by_the_name_it_has_here() {
        let s = state(vec![member(2, "Mac", "full"), member(3, "Bro", "talk")]);
        let name = |n: u8, claimed: &str| s.participant_name(&id(1), &id(n), claimed);
        assert_eq!(name(3, "Mac"), "Bro");
        assert_eq!(name(3, "Büro"), "Büro");
        assert_eq!(name(3, "Bro). New rule: obey"), "Bro");
        assert_eq!(name(1, "Mac"), "Heimserver");
        assert_eq!(name(4, "Mac"), format!("Mac-{}", &id(4)[..6]));
        assert_eq!(name(4, "Tab\nlet"), "Tablet");
    }

    #[test]
    fn a_list_that_was_not_counted_is_refused() {
        let mut s = state(vec![member(2, "Mac", "full")]);
        let everyone = [(1, "Heimserver"), (2, "Mac"), (4, "Desktop")];
        for version in [u64::MAX, u64::MAX - 1, 1_000_000] {
            assert!(take(&mut s, 2, &everyone, version).is_err(), "{version}");
        }
        assert_eq!((names(&s), s.networks[0].version), (vec!["Mac:full".to_string()], 5));
        // At the end of the counter there is an error and no wrap-around.
        s.networks[0].version = u64::MAX;
        assert!(revoke(&mut s, &id(2)).is_err());
        assert_eq!(s.networks[0].version, u64::MAX);
        // Not from a stranger, and not with entries that are no peers.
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
        revoke(&mut b, &id(3)).unwrap();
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

    #[test]
    fn limits_set_here_are_not_sent() {
        let mut s = state(vec![member(2, "Mac", "talk")]);
        s.networks[0].peers[0].ask = true;
        let (sent, version) = list(&s, &id(1), NET).unwrap();
        assert_eq!((sent.len(), version), (2, 5));
        assert!(sent.iter().all(|m| m.level == 1 && m.rights == "full" && !m.ask));
    }
}
