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

/// Creates a directory, and those above it that are missing, for its owner only.
pub fn private_dir(path: &std::path::Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).with_context(|| format!("creating {}", path.display()))
}

/// Creates the data directory, and closes one that others can look into: an
/// earlier version, or the plugin's launcher, made it like any other directory.
pub fn private_home() -> Result<()> {
    let dir = home();
    private_dir(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dir)?.permissions().mode();
        if mode & 0o077 != 0
            && let Err(e) = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
        {
            eprintln!("warning: other users of this machine may be able to read {}: {e}", dir.display());
        }
    }
    Ok(())
}

/// Opens a file to add to it; a new one can be read by its owner only.
pub fn append_private(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    // Windows locks a file (`daemon.lock`) only for one who may read it or write all of it.
    options.create(true).append(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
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
        let s = match std::fs::read_to_string(&p) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            // Not "none": `agora setup` would then make a new identity in its place.
            Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
        };
        Ok(Some(serde_json::from_str(&s).with_context(|| format!("parsing {}", p.display()))?))
    }

    pub fn save(&self) -> Result<()> {
        private_home()?;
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::testing::Home;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_state_that_cannot_be_read_is_not_one_that_is_missing() {
        let home = Home::new();
        assert!(State::load().unwrap().is_none());
        State::default().save().unwrap();
        assert!(State::load().unwrap().is_some());
        // Something that cannot be looked at: a link that leads to itself.
        std::fs::remove_file(State::path()).unwrap();
        std::os::unix::fs::symlink(home.0.join("state.json"), State::path()).unwrap();
        assert!(!State::path().exists() && State::load().is_err());
    }

    #[test]
    fn nobody_else_gets_into_the_data_directory() {
        let home = Home::new();
        std::fs::set_permissions(&home.0, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        State::default().save().unwrap();
        assert_eq!((mode(&home.0), mode(&State::path())), (0o700, 0o600));
        private_dir(&home.0.join("rooms/aa11")).unwrap();
        assert_eq!((mode(&home.0.join("rooms")), mode(&home.0.join("rooms/aa11"))), (0o700, 0o700));
        append_private(&home.0.join("events.log")).unwrap();
        assert_eq!(mode(&home.0.join("events.log")), 0o600);
    }
}
