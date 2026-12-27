//! Wire protocol: length-prefixed CBOR frames on a QUIC stream.

use anyhow::{Result, anyhow, bail};
use iroh::endpoint::{RecvStream, SendStream};
use serde::{Deserialize, Serialize};

pub const ALPN: &[u8] = b"agora-mesh/0";
/// The largest message on a link to a member.
pub const MAX_FRAME: u32 = 1 << 20;
/// The largest one of a peer that is not approved. All it sends is a PEER_HELLO and heartbeats.
pub const MAX_STRANGER_FRAME: u32 = 1 << 14;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Member {
    pub name: String,
    pub id: String,
    /// Knowledge level 1..=3, see ARCHITECTURE.md section 4.
    pub level: u8,
    /// "full", "read" or "talk".
    pub rights: String,
    /// A work package from a room this peer opened waits for a human on this
    /// machine before it is built here. Local policy, like level and rights.
    #[serde(default)]
    pub ask: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Msg {
    #[serde(rename = "PEER_HELLO")]
    Hello { peer_name: String, network: String, proof: String },
    #[serde(rename = "PEER_PENDING")]
    Pending,
    #[serde(rename = "PEER_APPROVE")]
    Approve {
        peer_name: String,
        members: Vec<Member>,
        /// Counts the changes to the member list; the higher one is the newer list.
        #[serde(default)]
        version: u64,
    },
    #[serde(rename = "PEER_REJECT")]
    Reject { reason: String },
    #[serde(rename = "MEMBERS")]
    Members {
        network: String,
        members: Vec<Member>,
        #[serde(default)]
        version: u64,
    },
    #[serde(rename = "HEARTBEAT")]
    Heartbeat,
    /// Opener to joiner: start a fresh session for this topic.
    #[serde(rename = "ROOM_INVITE")]
    RoomInvite {
        room_id: String,
        topic: String,
        turn_budget: u32,
        #[serde(default)]
        token_budget: u64,
        /// Normalized git remote of the project the room is about, if any.
        #[serde(default)]
        project: Option<String>,
        participants: Vec<Participant>,
        /// "" for a room, "ask" for a single question, "task" for a task.
        #[serde(default)]
        mode: String,
        /// For a peer invited into a running room: what was said so far.
        #[serde(default)]
        catch_up: Option<String>,
        /// Number of the last message before the invitation.
        #[serde(default)]
        seq: u32,
        /// Discuss without tools; a second session with tools does the work.
        #[serde(default)]
        lean: bool,
        /// The model every session of the room should use; each machine's default if none.
        #[serde(default)]
        model: Option<String>,
    },
    /// Joiner to opener: send the room's messages again from this number on.
    #[serde(rename = "RESEND")]
    Resend { room_id: String, from_seq: u32 },
    /// Opener to joiner after a reconnect: do you still have this room?
    #[serde(rename = "ROOM_PING")]
    RoomPing { room_id: String },
    #[serde(rename = "ROOM_JOIN")]
    RoomJoin { room_id: String },
    #[serde(rename = "ROOM_DECLINE")]
    RoomDecline { room_id: String, reason: String },
    /// Joiner to opener: a contribution that has no number yet.
    #[serde(rename = "SAY")]
    /// `tokens` is what the joiner's session has used in this room so far;
    /// `extra_turns` lets a human grant every peer more turns.
    Say {
        room_id: String,
        kind: String,
        text: String,
        #[serde(default)]
        tokens: u64,
        /// How many of them were read from a cache, if the joiner's harness says so.
        #[serde(default)]
        cached: Option<u64>,
        #[serde(default)]
        extra_turns: u32,
        /// Set when the contribution reports on a work package.
        #[serde(default)]
        package: Option<u32>,
        /// Counts the joiner's contributions, so one sent twice is used once.
        #[serde(default)]
        n: u32,
    },
    /// Opener to joiner: work on this package now.
    #[serde(rename = "WORK")]
    Work {
        room_id: String,
        package: u32,
        title: String,
        branch: String,
        taken_from: Option<String>,
        /// How long the package may take; 0 from a peer that does not say.
        #[serde(default)]
        minutes: u32,
        /// After a handover: the state the first owner's machine reported.
        #[serde(default)]
        note: Option<String>,
    },
    /// A new version of a shared-memory entry.
    #[serde(rename = "MEM_PUT")]
    MemPut { entry: crate::memory::MemEntry },
    /// How many rooms, questions and tasks a peer is working on right now.
    #[serde(rename = "BUSY")]
    Busy {
        rooms: u32,
        /// The program its sessions run in; a peer that does not say is on Claude Code.
        #[serde(default)]
        harness: Option<Harness>,
    },
    /// How much of its usage limit a peer has used.
    #[serde(rename = "STATUS")]
    Status { capacity: Capacity },
    /// Opener to joiners: a numbered contribution. `next` names who speaks now.
    #[serde(rename = "DISCUSS_MSG")]
    Discuss { room_id: String, seq: u32, from: String, from_name: String, kind: String, text: String, turns_left: u32, next: Option<String> },
    #[serde(rename = "ROOM_CLOSE")]
    RoomClose {
        room_id: String,
        reason: String,
        result: String,
        /// A human ended the room with `agora panic` on the opener's machine:
        /// a package that is being built for it is not finished first.
        #[serde(default)]
        panic: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Participant {
    pub id: String,
    pub name: String,
}

/// The program a peer's sessions run in, and what it can report.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Harness {
    /// The profile's name on that machine.
    pub name: String,
    /// "claude" or "acp".
    pub kind: String,
    #[serde(default)]
    pub model: Option<String>,
    /// Its prompts go to a service other than Anthropic's or the machine itself.
    #[serde(default)]
    pub external: bool,
    /// It reports how much of a usage limit is left.
    #[serde(default)]
    pub capacity: bool,
}

impl Harness {
    pub fn describe(&self) -> String {
        let model = self.model.as_deref().map(|m| format!(", {m}")).unwrap_or_default();
        format!("{}{model}{}", self.name, if self.external { ", external" } else { "" })
    }
}

/// A peer's remaining capacity, read from the rate-limit information Claude Code
/// prints with every turn.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Capacity {
    /// Used share of the tightest usage window, 0.0 to 1.0.
    pub utilization: f32,
    /// When that window resets, Unix seconds; 0 if unknown.
    pub resets_at: u64,
    pub limited: bool,
}

impl Capacity {
    /// Reads `rate_limit_info` of a `rate_limit_event`.
    pub fn from_event(info: &serde_json::Value) -> Option<Capacity> {
        let status = info["status"].as_str()?;
        let mut utilization = 0.0f32;
        let mut resets_at = info["resetsAt"].as_u64().unwrap_or(0);
        if let Some(windows) = info["unifiedWindows"].as_object() {
            for w in windows.values() {
                let u = w["utilization"].as_f64().unwrap_or(0.0) as f32;
                if u > utilization {
                    utilization = u;
                    resets_at = w["resetsAt"].as_u64().unwrap_or(resets_at);
                }
            }
        }
        let threshold = std::env::var("AGORA_LIMIT_AT").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.97);
        Some(Capacity { utilization, resets_at, limited: !status.starts_with("allowed") || utilization >= threshold })
    }

    pub fn describe(&self) -> String {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let reset = if self.resets_at > now {
            let m = (self.resets_at - now) / 60;
            format!(", resets in {}h{:02}m", m / 60, m % 60)
        } else {
            String::new()
        };
        if self.limited { format!("at its usage limit{reset}") } else { format!("{:.0} % of its limit used{reset}", self.utilization * 100.0) }
    }
}

/// Reads the packages of a SPLIT_WORK message: one line per package in the
/// form `- <peer name>: <package>`. Returns the index into `names` and the title.
/// Some sessions write a name on a line of its own and the package below it.
pub fn parse_packages(text: &str, names: &[String]) -> Vec<(usize, String)> {
    let named = |line: &str| {
        let (who, title) = package_line(line)?;
        let (i, _) = owner(who, names.iter().map(String::as_str))?;
        Some((i, title.to_string()))
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        let Some((i, mut title)) = named(line) else { continue };
        if title.is_empty() {
            let below: Vec<&str> = lines[n + 1..].iter().copied().take_while(|line| named(line).is_none()).collect();
            title = package_below(&below);
        }
        if !title.is_empty() {
            out.push((i, title));
        }
    }
    out
}

/// The package under a name: its list, or the first paragraph if there is none.
fn package_below(lines: &[&str]) -> String {
    let item = |line: &&str| {
        let (mark, rest) = line.trim().split_once(' ')?;
        let number = mark.strip_suffix(['.', ')']).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        (number || matches!(mark, "-" | "*" | "•")).then(|| rest.trim().to_string())
    };
    let items: Vec<String> = lines.iter().filter_map(item).filter(|item| !item.is_empty()).collect();
    if !items.is_empty() {
        return items.join("; ");
    }
    let paragraph = lines.iter().map(|line| line.trim()).skip_while(|line| line.is_empty()).take_while(|line| !line.is_empty());
    paragraph.collect::<Vec<_>>().join(" ")
}

/// The name and the package of a line that gives somebody one. The package is
/// empty if nothing follows the name.
fn package_line(line: &str) -> Option<(&str, &str)> {
    let line = line.trim().trim_start_matches(|c: char| c == '-' || c == '*' || c == '.' || c == ')' || c.is_ascii_digit() || c == ' ');
    let (who, title) = line.split_once(':')?;
    // "**Mac:** backend" has emphasis on both sides of the colon.
    let (who, title) = (who.trim().trim_matches(['*', '`', '"']), title.trim().trim_start_matches("**").trim());
    (!who.is_empty()).then_some((who, title))
}

/// Which of the names `who` is, and the part of it that is the name: sessions
/// also write "Mac (branch docs)" or "Mac (me)". A name can have a bracket
/// itself, so all of it counts first.
fn owner<'a, 'b>(who: &'a str, names: impl Iterator<Item = &'b str> + Clone) -> Option<(usize, &'a str)> {
    let before = |cut: Option<(&'a str, &'a str)>| cut.map_or(who, |(before, _)| before).trim().trim_matches(['*', '`', '"']);
    [who, before(who.rsplit_once('(')), before(who.split_once('('))]
        .into_iter()
        .find_map(|part| names.clone().position(|name| name.to_lowercase() == part.to_lowercase()).map(|i| (i, part)))
}

/// A SPLIT_WORK message with other names for the owners of the packages. Each
/// machine has its own name for a peer, and a split goes by the names.
pub fn rename_owners<'a>(text: &str, names: impl Iterator<Item = (&'a str, &'a str)> + Clone) -> String {
    let line = |line: &str| {
        let who = package_line(line).map(|(who, _)| who)?;
        let (i, who) = owner(who, names.clone().map(|(from, _)| from))?;
        let (from, to) = names.clone().nth(i)?;
        (from != to).then(|| line.replacen(who, to, 1))
    };
    text.split('\n').map(|l| line(l).unwrap_or_else(|| l.to_string())).collect::<Vec<_>>().join("\n")
}

/// Kinds an agent may put on the first line of a contribution.
pub const KINDS: [&str; 8] = ["PROPOSAL", "CRITIQUE", "QUESTION", "ANSWER", "SPLIT_WORK", "PASS", "CONSENSUS", "NEED_HUMAN"];

/// The kind a peer gave a message, as it can stand in the head of one: capital
/// letters, for a kind of a later version too.
pub fn clean_kind(kind: &str) -> String {
    let out: String = kind.chars().filter(|c| c.is_ascii_uppercase() || *c == '_').take(20).collect();
    if out.is_empty() { "PROPOSAL".to_string() } else { out }
}

/// Splits a session's answer into kind and text. Some begin with a sentence of
/// their own, so where there is a `default`, a later line that is nothing but
/// a kind counts before it. A report has none: it has to begin with its kind,
/// because what a session makes up can hold a line like that too.
pub fn parse_kind(reply: &str, default: &str, allowed: &[&str]) -> (String, String) {
    let reply = reply.trim();
    let (first, rest) = reply.split_once('\n').unwrap_or((reply, ""));
    let (head, tail) = first.split_once(':').unwrap_or((first, ""));
    // "**Done.**" is DONE: emphasis and a full stop are not part of the kind.
    let head = head.trim().trim_matches(|c| c == '*' || c == '#' || c == '`' || c == '.' || c == '!').trim().to_uppercase().replace(' ', "_");
    if allowed.contains(&head.as_str()) {
        let text = format!("{}\n{}", tail.trim(), rest).trim().to_string();
        return (head, text);
    }
    // "SPLIT_WORK (revised with #6)" and "CONSENSUS - with one note": the rest of the line belongs to the text.
    if !default.is_empty()
        && let Some(kind) = allowed.iter().find(|kind| {
            let rest = first.trim_start_matches(['*', '`']).strip_prefix(**kind).map(|rest| rest.trim_start_matches(['*', '`']));
            rest.is_some_and(|rest| rest.starts_with(' ') && rest.trim_start().starts_with(['(', '-', '–', '—']))
        })
    {
        let text = reply.trim_start_matches(['*', '`'])[kind.len()..].trim_start_matches(['*', '`']).trim();
        // "CONSENSUS (once the tests are mine)" agrees to something else than what stands, and work could start on it.
        if *kind == "CONSENSUS" && allowed.contains(&"CRITIQUE") && has_condition(text.lines().next().unwrap_or("")) {
            return ("CRITIQUE".to_string(), reply.to_string());
        }
        return (kind.to_string(), text.to_string());
    }
    let bare = |line: &str| line.trim().trim_matches(['*', '`']).to_string();
    let mut lines: Vec<&str> = reply.lines().collect();
    match lines.iter().position(|line| allowed.contains(&bare(line).as_str())) {
        Some(i) if !default.is_empty() => {
            let kind = bare(lines.remove(i));
            (kind, lines.join("\n").trim().to_string())
        }
        _ => (default.to_string(), reply.to_string()),
    }
}

/// Whether a remark takes back a part of what it is about.
fn has_condition(remark: &str) -> bool {
    let words = remark.to_lowercase().replace('\u{2019}', "'");
    words
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .any(|word| matches!(word, "not" | "once" | "if" | "unless" | "until" | "after" | "except" | "but" | "provided" | "cannot") || word.ends_with("n't"))
}

/// Whether the last message of a room divides the work: `Some(true)` if it
/// begins with SPLIT_WORK, `Some(false)` if that is only further down, where a
/// result can quote a split too, or is written like a heading. Work starts on
/// this, so it is not guessed.
pub fn last_split(reply: &str) -> Option<bool> {
    let marks = |line: &str| parse_kind(line, "RESULT", &["SPLIT_WORK"]).0 == "SPLIT_WORK";
    let mut lines = reply.trim().lines();
    if lines.next().is_some_and(|line| line.contains("SPLIT_WORK") && marks(line)) {
        return Some(true);
    }
    reply.lines().any(marks).then_some(false)
}

pub async fn write_msg(send: &mut SendStream, msg: &Msg) -> Result<()> {
    let mut buf = Vec::new();
    ciborium::into_writer(msg, &mut buf)?;
    send.write_all(&(buf.len() as u32).to_be_bytes()).await.map_err(|e| anyhow!("{e}"))?;
    send.write_all(&buf).await.map_err(|e| anyhow!("{e}"))?;
    Ok(())
}

/// Reads one message. `limit` is asked for the largest size once a message
/// begins, because a peer can be approved while this waits for it.
pub async fn read_msg(recv: &mut RecvStream, limit: impl Fn() -> u32) -> Result<Msg> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await.map_err(|e| anyhow!("{e}"))?;
    let len = u32::from_be_bytes(len);
    if len > limit() {
        bail!("frame too large: {len}");
    }
    let mut buf = vec![0u8; len as usize];
    recv.read_exact(&mut buf).await.map_err(|e| anyhow!("{e}"))?;
    Ok(ciborium::from_reader(buf.as_slice())?)
}

/// Network ids are generated as hex. One that arrives in a network ID or a
/// message must look the same before it is stored or used in a path.
pub fn valid_network_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.chars().all(|c| c.is_ascii_hexdigit())
}

/// A model name becomes an argument of `claude`. It may be an alias or a full
/// name such as `fable`, `claude-sonnet-5-5` or `opus[1m]`, and nothing else.
pub fn valid_model(model: &str) -> bool {
    let mut chars = model.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric()) && model.len() <= 64 && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '[' | ']'))
}

/// A peer's own name for itself, reduced to what is safe to show and to type.
pub fn clean_name(name: &str) -> String {
    let out: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).take(32).collect();
    if out.is_empty() { "peer".to_string() } else { out }
}

/// Proof that a joiner knows the network secret, bound to its own id.
pub fn proof(secret: &str, joiner_id: &str) -> String {
    blake3::hash(format!("agora-join|{secret}|{joiner_id}").as_bytes()).to_hex().to_string()
}

const WORDS: [&str; 64] = [
    "amber", "anchor", "apple", "arrow", "badge", "bamboo", "beacon", "birch", "bridge", "cabin", "candle", "canyon", "cedar", "cloud", "cobalt", "comet", "copper", "coral",
    "delta", "desert", "ember", "falcon", "fern", "flint", "forest", "garnet", "glacier", "harbor", "hazel", "island", "ivory", "jade", "kettle", "lagoon", "lantern", "maple",
    "marble", "meadow", "nickel", "oasis", "olive", "onyx", "orchid", "pebble", "pine", "plum", "quartz", "raven", "reef", "river", "saffron", "salmon", "silver", "spruce",
    "thistle", "timber", "tulip", "umber", "valley", "velvet", "walnut", "willow", "winter", "zephyr",
];

/// Sixteen bits as a made-up word that can be read out: "babad", "lusab".
fn made_up_word(bits: u16) -> String {
    let consonant = |shift: u16| b"bdfghjklmnprstvz"[(bits >> shift & 15) as usize] as char;
    let vowel = |shift: u16| b"aiou"[(bits >> shift & 3) as usize] as char;
    [consonant(12), vowel(10), consonant(6), vowel(4), consonant(0)].iter().collect()
}

/// How many of the words a version before 0.6.2 shows.
pub const OLD_WORDS: usize = 4;

/// Eight words both humans compare before approving. Same on both sides. The
/// first four are all that versions before 0.6.2 show; they hold 24 bits, which
/// somebody who tries many keys can match, and the other four hold 64 more.
pub fn words(id_a: &str, id_b: &str) -> String {
    let (a, b) = if id_a <= id_b { (id_a, id_b) } else { (id_b, id_a) };
    let hash = |purpose: &str| *blake3::hash(format!("{purpose}|{a}|{b}").as_bytes()).as_bytes();
    let known = hash("agora-words")[..OLD_WORDS].iter().map(|x| WORDS[(*x & 63) as usize].to_string()).collect::<Vec<_>>();
    let more = hash("agora-words-2")[..8].chunks(2).map(|x| made_up_word(u16::from_be_bytes([x[0], x[1]]))).collect::<Vec<_>>();
    [known, more].concat().join(" ")
}

/// Whether the words a human typed are the ones of this pair. All eight: the four
/// that a version before 0.6.2 shows are too few.
pub fn words_match(typed: &str, words: &str) -> bool {
    let typed: Vec<String> = typed.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    let words: Vec<&str> = words.split(' ').collect();
    typed.len() == words.len() && typed.iter().zip(&words).all(|(a, b)| a == b)
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Ticket {
    pub network: String,
    pub secret: String,
    pub opener: String,
}

impl Ticket {
    pub fn encode(&self) -> String {
        let mut buf = Vec::new();
        ciborium::into_writer(self, &mut buf).expect("ticket encodes");
        format!("agora1{}", data_encoding::BASE32_NOPAD.encode(&buf).to_lowercase())
    }

    pub fn decode(s: &str) -> Result<Self> {
        let body = s.trim().strip_prefix("agora1").ok_or_else(|| anyhow!("not a network ID (must start with agora1)"))?;
        let buf = data_encoding::BASE32_NOPAD.decode(body.to_uppercase().as_bytes()).map_err(|_| anyhow!("network ID is damaged"))?;
        Ok(ciborium::from_reader(buf.as_slice())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emphasis_and_a_full_stop_are_not_part_of_the_kind() {
        assert_eq!(parse_kind("**Done.**\nAll of it.", "", &["DONE", "BLOCKED"]), ("DONE".to_string(), "All of it.".to_string()));
        assert_eq!(parse_kind("BLOCKED: no access", "", &["DONE", "BLOCKED"]), ("BLOCKED".to_string(), "no access".to_string()));
        // A tool call written as text is no report.
        assert_eq!(parse_kind("Bash<arg_key>command</arg_key>", "", &["DONE", "BLOCKED"]).0, "");
    }

    #[test]
    fn ticket_roundtrip() {
        let t = Ticket { network: "n1".into(), secret: "s".into(), opener: "abc".into() };
        let d = Ticket::decode(&t.encode()).unwrap();
        assert_eq!((d.network, d.secret, d.opener), ("n1".into(), "s".into(), "abc".into()));
        assert!(Ticket::decode("nonsense").is_err());
    }

    #[test]
    fn words_are_symmetric_and_bound_to_ids() {
        assert_eq!(words("a", "b"), words("b", "a"));
        assert_ne!(words("a", "b"), words("a", "c"));
        assert_eq!(words("a", "b").split(' ').count(), 8);
        // The first four are what a machine on 0.6.1 shows for the same pair.
        assert_eq!(words("a", "b").split(' ').take(4).collect::<Vec<_>>(), ["raven", "timber", "saffron", "anchor"]);
        assert_eq!((made_up_word(0), made_up_word(0xffff)), ("babab".to_string(), "zuzuz".to_string()));
    }

    #[test]
    fn typed_words_are_the_ones_of_the_pair() {
        let all = words("a", "b");
        let four = all.split(' ').take(4).collect::<Vec<_>>().join(" ");
        assert!(words_match(&all, &all) && words_match(&all.to_uppercase().replace(' ', ", "), &all));
        for wrong in ["", "amber", &four, &all[..all.len() - 1], &four[1..], &words("a", "c"), &format!("{four} babab")] {
            assert!(!words_match(wrong, &all), "{wrong}");
        }
    }

    #[test]
    fn kind_is_read_from_the_first_line() {
        assert_eq!(parse_kind("CRITIQUE\nno", "PROPOSAL", &KINDS), ("CRITIQUE".into(), "no".into()));
        assert_eq!(parse_kind("**need human**: decide\nplease", "PROPOSAL", &KINDS), ("NEED_HUMAN".into(), "decide\nplease".into()));
        assert_eq!(parse_kind("I think so", "PROPOSAL", &KINDS), ("PROPOSAL".into(), "I think so".into()));
        assert_eq!(parse_kind("CONSENSUS", "PROPOSAL", &["KNOWN_MISSING"]), ("PROPOSAL".into(), "CONSENSUS".into()));
    }

    #[test]
    fn a_sentence_before_the_kind_does_not_make_a_proposal_of_it() {
        assert_eq!(
            parse_kind("I looked at the files.\n\n**CRITIQUE**\nNobody owns the tests.", "PROPOSAL", &KINDS),
            ("CRITIQUE".into(), "I looked at the files.\n\nNobody owns the tests.".into())
        );
        // A heading, a word in a sentence and what is quoted are none.
        for text in ["My plan.\n## Question\nWho tests it?", "Plan.\nAnswer\nx", "Plan.\nThen send CONSENSUS", "Plan.\n| CONSENSUS", "Plan.\nPASS: x"] {
            assert_eq!(parse_kind(text, "PROPOSAL", &KINDS), ("PROPOSAL".into(), text.into()));
        }
        // As real sessions wrote them.
        assert_eq!(parse_kind("SPLIT_WORK (revised with #6)\n- Mac: x", "PROPOSAL", &KINDS), ("SPLIT_WORK".into(), "(revised with #6)\n- Mac: x".into()));
        assert_eq!(parse_kind("**CONSENSUS** — with one note.", "PROPOSAL", &KINDS), ("CONSENSUS".into(), "— with one note.".into()));
        for sentence in ["PASS the value on (as text).", "ANSWERS (all of them) are below.", "PASS-through is fine."] {
            assert_eq!(parse_kind(sentence, "PROPOSAL", &KINDS), ("PROPOSAL".into(), sentence.into()));
        }
        // A report has to begin with its kind.
        assert_eq!(parse_kind("Bash: git push\nDONE\nPushed.", "", &["DONE", "BLOCKED"]).0, "");
    }

    #[test]
    fn packages_are_read_from_split_work() {
        let names = vec!["Mac".to_string(), "Heimserver".to_string()];
        let text = "We split it:\n- Mac: backend API\n* **heimserver**: frontend\n2. Nobody: ignored\n- Mac:";
        assert_eq!(parse_packages(text, &names), vec![(0, "backend API".to_string()), (1, "frontend".to_string())]);
        assert!(parse_packages("no packages here", &names).is_empty());
        // As real sessions wrote them.
        let text = "- Mac (branch `tests/calc` from `main`): the tests\n- **Heimserver (me):** the readme\n- **Mac**: the hints\n- Macbook (new): ignored\n- (Mac): ignored";
        assert_eq!(parse_packages(text, &names), vec![(0, "the tests".to_string()), (1, "the readme".to_string()), (0, "the hints".to_string())]);
        // A name on a line of its own, with the package below it.
        let text = "**Mac:** backend\n**Heimserver:**\n- the frontend\n  1. its tests\n\n**Mac (me):**\n\nThe docs, in\ntwo parts.\n\nThat is all.\n**Heimserver**:\n";
        let titles = [(0, "backend"), (1, "the frontend; its tests"), (0, "The docs, in two parts.")];
        assert_eq!(parse_packages(text, &names), titles.map(|(i, t)| (i, t.to_string())));
    }

    #[test]
    fn a_name_with_a_bracket_is_not_the_name_before_it() {
        let names = ["Mac", "Mac(work)"].map(str::to_string);
        let text = "- Mac(work): deploy\n- Mac: docs\n- Mac (me): tests\n- mac(work) (me): x";
        assert_eq!(parse_packages(text, &names), [(1, "deploy"), (0, "docs"), (0, "tests"), (1, "x")].map(|(i, t)| (i, t.to_string())));
        let here = [("Mac", "Bro"), ("Mac(work)", "Macwork")];
        assert_eq!(rename_owners("- Mac(work): deploy\n**Mac:**\n- docs", here.iter().copied()), "- Macwork: deploy\n**Bro:**\n- docs");
    }

    #[test]
    fn an_agreement_with_a_condition_is_none() {
        for text in [
            "CONSENSUS (not yet, first the frontend has to go to Mac): I cannot do it.",
            "**CONSENSUS** — once the tests are mine",
            "CONSENSUS - I don\u{2019}t see who tests it\nx",
        ] {
            assert_eq!(parse_kind(text, "PROPOSAL", &KINDS), ("CRITIQUE".into(), text.into()));
        }
        assert_eq!(parse_kind("CONSENSUS (checked the interfaces)\nIf it fails, we see it.", "PROPOSAL", &KINDS).0, "CONSENSUS");
        assert_eq!(parse_kind("SPLIT_WORK (not final)\n- Mac: x", "PROPOSAL", &KINDS).0, "SPLIT_WORK");
    }

    #[test]
    fn the_last_message_divides_the_work_only_on_its_first_line() {
        for split in ["SPLIT_WORK\n- Mac: x", "\n**SPLIT_WORK:**\n- Mac: x", "SPLIT_WORK (as agreed)\n- Mac: x", "SPLIT_WORK - Mac: x"] {
            assert_eq!(last_split(split), Some(true), "{split}");
        }
        for unclear in ["Nothing was built. The plan:\n```\nSPLIT_WORK\n- Mac: x\n```", "Here is the split.\nSPLIT_WORK:\n- Mac: x", "Split work:\n- Mac: x"] {
            assert_eq!(last_split(unclear), Some(false), "{unclear}");
        }
        for result in ["", "Nothing was built, because no SPLIT_WORK was agreed.", "The plan.\n- Mac: x"] {
            assert_eq!(last_split(result), None, "{result}");
        }
    }

    #[test]
    fn a_split_goes_from_one_machine_to_another() {
        // This machine calls them Mac and Mac-2, the other one the other way round.
        let names = [("Mac", "Mac-2"), ("Mac-2", "Mac"), ("Bro", "Büro")];
        assert_eq!(rename_owners("- Mac (branch Mac): a\n- **Mac-2 (me):** b", names.iter().copied()), "- Mac-2 (branch Mac): a\n- **Mac (me):** b");
        let text = "We split it, Mac:\n- Mac: backend for Mac\n* **mac-2**: docs\n3. Bro: tests\n- Nobody: x\n\nMac-2 agreed.";
        let there = rename_owners(text, names.iter().copied());
        assert_eq!(there, "We split it, Mac:\n- Mac-2: backend for Mac\n* **Mac**: docs\n3. Büro: tests\n- Nobody: x\n\nMac-2 agreed.");
        assert_eq!(rename_owners(&there, names.iter().map(|(a, b)| (*b, *a))), text.replace("mac-2", "Mac-2"));
    }

    #[test]
    fn capacity_is_read_from_a_rate_limit_event() {
        let info = serde_json::json!({"status": "allowed", "resetsAt": 10, "unifiedWindows": {
            "five_hour": {"utilization": 0.1, "resetsAt": 10}, "seven_day": {"utilization": 0.42, "resetsAt": 99}}});
        assert_eq!(Capacity::from_event(&info), Some(Capacity { utilization: 0.42, resets_at: 99, limited: false }));
        let full = serde_json::json!({"status": "rejected", "resetsAt": 10});
        assert!(Capacity::from_event(&full).unwrap().limited);
        let near = serde_json::json!({"status": "allowed", "unifiedWindows": {"five_hour": {"utilization": 0.99, "resetsAt": 5}}});
        assert!(Capacity::from_event(&near).unwrap().limited);
    }

    #[test]
    fn a_model_name_cannot_smuggle_in_an_option() {
        for ok in ["fable", "claude-sonnet-5-5", "opus[1m]", "haiku"] {
            assert!(valid_model(ok), "{ok}");
        }
        for bad in ["", "--dangerously-skip-permissions", "-p", "a b", "x;y", &"m".repeat(65)] {
            assert!(!valid_model(bad), "{bad}");
        }
    }

    #[test]
    fn names_and_network_ids_from_peers_are_checked() {
        assert_eq!(clean_name("Heim server\n\"; rm -rf ~"), "Heimserverrm-rf");
        assert_eq!(clean_name("\n\t"), "peer");
        assert_eq!(clean_name(&"x".repeat(100)).len(), 32);
        assert!(valid_network_id("0a1b2c3d4e5f"));
        assert!(!valid_network_id("../../.claude"));
        assert!(!valid_network_id(""));
    }

    #[test]
    fn a_message_of_another_version_is_read() {
        /// As 0.7.0 has them.
        #[derive(Debug, Serialize, Deserialize, PartialEq)]
        #[serde(tag = "type")]
        enum Before {
            #[serde(rename = "ROOM_CLOSE")]
            RoomClose { room_id: String, reason: String, result: String },
            #[serde(rename = "SAY")]
            Say { room_id: String, kind: String, text: String, tokens: u64, extra_turns: u32, package: Option<u32>, n: u32 },
        }
        fn sent<A: Serialize, B: serde::de::DeserializeOwned>(msg: &A) -> B {
            let mut buf = Vec::new();
            ciborium::into_writer(msg, &mut buf).unwrap();
            ciborium::from_reader(buf.as_slice()).unwrap()
        }
        let closed = || ("r1".to_string(), "error".to_string(), "room stopped by `agora panic`".to_string());
        let (room_id, reason, result) = closed();
        let before = Before::RoomClose { room_id, reason, result };
        // It says no reason that anything goes by.
        assert!(matches!(sent(&before), Msg::RoomClose { panic: false, .. }));
        let (room_id, reason, result) = closed();
        assert_eq!(sent::<_, Before>(&Msg::RoomClose { room_id, reason, result, panic: true }), before);
        let answer = || ("r1".to_string(), "ANSWER".to_string(), "Friday.".to_string());
        let (room_id, kind, text) = answer();
        let before = Before::Say { room_id, kind, text, tokens: 63004, extra_turns: 0, package: None, n: 1 };
        // Not 0: nobody has said that nothing came from the cache.
        assert!(matches!(sent(&before), Msg::Say { tokens: 63004, cached: None, .. }));
        let (room_id, kind, text) = answer();
        let now = Msg::Say { room_id, kind, text, tokens: 63004, cached: Some(52000), extra_turns: 0, package: None, n: 1 };
        assert_eq!(sent::<_, Before>(&now), before);
        assert!(matches!(sent(&now), Msg::Say { cached: Some(52000), .. }));
    }

    #[test]
    fn proof_depends_on_secret_and_id() {
        assert_ne!(proof("s1", "id"), proof("s2", "id"));
        assert_ne!(proof("s1", "id"), proof("s1", "other"));
    }
}
