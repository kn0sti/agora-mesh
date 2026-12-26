//! What the unit tests share: a data directory per test and the peers in it.

use std::cell::RefCell;
use std::path::PathBuf;

use iroh::SecretKey;

use crate::proto::Member;
use crate::state::{NetStatus, Network};

thread_local! {
    static HOME: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// The data directory of the test that runs on this thread, if it has one.
pub fn home() -> Option<PathBuf> {
    HOME.with(|h| h.borrow().clone())
}

/// A data directory for one test, removed when the test ends.
pub struct Home(pub PathBuf);

impl Home {
    pub fn new() -> Home {
        let dir = std::env::temp_dir().join(format!("agora-test-{}-{:016x}", std::process::id(), rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        HOME.with(|h| *h.borrow_mut() = Some(dir.clone()));
        Home(dir)
    }

    /// Sessions of this test run on the scripted stand-in for Claude. The
    /// arguments of every start are in the file `fake-args.log`.
    #[cfg(unix)]
    pub fn with_fake_sessions(self) -> Home {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-claude.sh");
        let toml = format!("default = \"fake\"\n[profile.fake]\nkind = \"claude\"\ncommand = [\"bash\", {script:?}]\n[profile.fake.env]\nAGORA_HOME = {:?}\n", self.0);
        std::fs::write(self.0.join("harness.toml"), toml).unwrap();
        self
    }

    /// The same, with a setting of that script.
    #[cfg(unix)]
    pub fn with_fake_sessions_that(self, setting: &str) -> Home {
        let home = self.with_fake_sessions();
        let toml = home.read("harness.toml");
        std::fs::write(home.0.join("harness.toml"), format!("{toml}{setting}\n")).unwrap();
        home
    }

    pub fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.0.join(file)).unwrap_or_default()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        HOME.with(|h| *h.borrow_mut() = None);
        // A session that is just being ended can still write into it.
        for _ in 0..50 {
            if std::fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// The secret key of the test's peer number `n`.
pub fn key(n: u8) -> [u8; 32] {
    [n; 32]
}

/// The peer id of the test's peer number `n`.
pub fn id(n: u8) -> String {
    SecretKey::from_bytes(&key(n)).public().to_string()
}

pub fn member(n: u8, name: &str, rights: &str) -> Member {
    Member { name: name.into(), id: id(n), level: 1, rights: rights.into(), ask: false }
}

pub fn network(peers: Vec<Member>) -> Network {
    Network { id: "0a1b2c".into(), secret: "5ec2e7".into(), status: NetStatus::Active, opener: id(1), peers, version: 5, seen: 0 }
}
