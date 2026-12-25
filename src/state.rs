//! Persistent state of one daemon: identity, networks, peers.

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::proto::Member;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum NetStatus {
    Active,
    /// We sent a join request and wait for a human on the other side.
    Joining,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Network {
    pub id: String,
    pub secret: String,
    pub status: NetStatus,
    /// Peer we dial while joining.
    pub opener: String,
    /// All other members (never contains ourselves).
    pub peers: Vec<Member>,
    /// Counts the changes to the member list. A list from a peer replaces
    /// ours only if its count is higher, so a peer that was away cannot bring
    /// back a member that was revoked meanwhile.
    #[serde(default)]
    pub version: u64,
    /// The highest count of a list that was not taken over as it was. The next
    /// change made here counts on from it.
    #[serde(default)]
    pub seen: u64,
}

/// What this machine remembers of a peer that is no longer a member.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Former {
    pub network: String,
    /// With the settings it had here, which hold again if it comes back.
    pub peer: Member,
    /// Revoked on this machine: no member list brings it back.
    pub revoked: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    pub name: String,
    pub secret_key: String,
    #[serde(default)]
    pub networks: Vec<Network>,
    /// Peers that were members, see members.rs.
    #[serde(default)]
    pub former: Vec<Former>,
    /// Local clones a room session may be started in, see project.rs.
    #[serde(default)]
    pub projects: Vec<String>,
    /// Terms that must never be written to the shared memory from this machine.
    #[serde(default)]
    pub blocklist: Vec<String>,
    /// Obsidian vault folder that mirrors the shared memory.
    #[serde(default)]
    pub obsidian: Option<String>,
    /// Shell command run for every event, see `agora notify`.
    #[serde(default)]
    pub notify: Option<String>,
}

/// Data directory. `AGORA_HOME` overrides it, which lets two daemons run on one machine.
pub fn home() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = crate::testing::home() {
        return dir;
    }
    match std::env::var_os("AGORA_HOME") {
        Some(p) => PathBuf::from(p),
        None => dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".agora"),
    }
}

/// Writes a file only its owner can read, from the first byte on.
pub fn write_private(path: &std::path::Path, content: &str) -> Result<()> {
    use std::io::Write;
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(path).with_context(|| format!("writing {}", path.display()))?;
    f.write_all(content.as_bytes())?;
    Ok(())
}

impl State {
    pub fn path() -> PathBuf {
        home().join("state.json")
    }

    pub fn load() -> Result<Option<State>> {
        let p = Self::path();
        if !p.exists() {
            return Ok(None);
        }
        let s = std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
        Ok(Some(serde_json::from_str(&s).with_context(|| format!("parsing {}", p.display()))?))
    }

    pub fn save(&self) -> Result<()> {
        std::fs::create_dir_all(home())?;
        let p = Self::path();
        let tmp = p.with_extension("json.tmp");
        write_private(&tmp, &serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &p)?;
        Ok(())
    }

    pub fn network_mut(&mut self, id: &str) -> Option<&mut Network> {
        self.networks.iter_mut().find(|n| n.id == id)
    }

    pub fn network(&self, id: &str) -> Option<&Network> {
        self.networks.iter().find(|n| n.id == id)
    }
}
