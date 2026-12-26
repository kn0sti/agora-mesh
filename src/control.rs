//! How the `agora` command and the daemon of one machine talk: one request and
//! one answer per connection to 127.0.0.1.
//!
//! Other users of the machine can connect to the daemon's port, and can listen
//! on it once the daemon is gone. So both sides prove first that they know the
//! token in `daemon.json`, which only the user can read, and the token itself
//! is never sent. A command says nothing to a port that cannot prove it.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use crate::state::home;

/// How long the daemon waits for a command to say who it is.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a command waits for the daemon to do so. It can be busy.
const PROOF_TIMEOUT: Duration = Duration::from_secs(30);
/// The same if the daemon's process is not there.
const GONE_TIMEOUT: Duration = Duration::from_secs(3);

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What the `agora` command reads to find the running daemon.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DaemonInfo {
    pub port: u16,
    pub token: String,
    pub pid: u32,
    /// The daemon proves that it knows the token. One before 0.6.2 does not.
    #[serde(default)]
    pub proves: bool,
    /// The daemon's version; empty before 0.6.2.
    #[serde(default)]
    pub version: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    /// The command's proof; from a command before 0.6.2 the token itself.
    pub token: String,
    pub cmd: String,
    #[serde(default)]
    pub args: HashMap<String, String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    pub text: String,
}

/// The first line of a command.
#[derive(Serialize, Deserialize)]
struct Hello {
    nonce: String,
}

/// The daemon's answer to it.
#[derive(Serialize, Deserialize)]
struct Proof {
    nonce: String,
    proof: String,
}

/// Shows that one side knows the token, for this connection only.
fn proof(token: &str, side: &str, command: &str, daemon: &str) -> String {
    let key = blake3::derive_key("agora-mesh 2026-12 control connection", token.as_bytes());
    blake3::keyed_hash(&key, format!("{side}|{command}|{daemon}").as_bytes()).to_hex().to_string()
}

/// Compares in the same time wherever the two differ.
pub fn same(a: &str, b: &str) -> bool {
    blake3::hash(a.as_bytes()) == blake3::hash(b.as_bytes())
}

fn nonce() -> String {
    data_encoding::HEXLOWER.encode(&rand::random::<[u8; 16]>())
}

/// A version as numbers that can be compared.
fn numbers(version: &str) -> Vec<u32> {
    version.split(['.', '-', '+']).map_while(|n| n.parse().ok()).collect()
}

impl DaemonInfo {
    /// An earlier version than this command, whose rules are the ones that hold as long as it runs.
    pub fn outdated(&self) -> bool {
        numbers(&self.version) < numbers(VERSION)
    }

    pub fn path() -> std::path::PathBuf {
        home().join("daemon.json")
    }

    pub fn read() -> Option<DaemonInfo> {
        serde_json::from_str(&std::fs::read_to_string(Self::path()).ok()?).ok()
    }

    /// Whether the process that wrote the file still runs as this user. A
    /// daemon that was killed leaves its file behind.
    fn alive(&self) -> bool {
        #[cfg(unix)]
        {
            let quiet = std::process::Stdio::null;
            let check = std::process::Command::new("kill").args(["-0", &self.pid.to_string()]).stdin(quiet()).stdout(quiet()).stderr(quiet()).status();
            check.map_or(true, |s| s.success())
        }
        #[cfg(not(unix))]
        true
    }
}

/// A connection to the daemon of this data directory.
pub struct Connection {
    stream: BufReader<TcpStream>,
    /// What the request carries.
    token: String,
    pub port: u16,
}

impl Connection {
    /// Connects to the daemon; none if it does not run. Whoever else listens on
    /// its port is told nothing.
    pub fn open(info: &DaemonInfo) -> Result<Option<Connection>> {
        let alive = info.alive();
        // A daemon before 0.6.2 cannot prove who it is, so at least its process has to be there.
        if !info.proves && !alive {
            return Ok(None);
        }
        let Ok(stream) = TcpStream::connect_timeout(&([127, 0, 0, 1], info.port).into(), Duration::from_secs(2)) else { return Ok(None) };
        let mut stream = BufReader::new(stream);
        if !info.proves {
            return Ok(Some(Connection { stream, token: info.token.clone(), port: info.port }));
        }
        stream.get_ref().set_read_timeout(Some(if alive { PROOF_TIMEOUT } else { GONE_TIMEOUT }))?;
        let mine = nonce();
        let mut line = String::new();
        let hello = format!("{}\n", serde_json::to_string(&Hello { nonce: mine.clone() })?);
        let answered = stream.get_mut().write_all(hello.as_bytes()).and_then(|()| (&mut stream).take(1024).read_line(&mut line));
        if alive && answered.is_err_and(|e| matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)) {
            bail!("the daemon (process {}) does not answer; if this stays so, end that process and try again", info.pid);
        }
        let Ok(theirs) = serde_json::from_str::<Proof>(&line) else { return Ok(None) };
        if !same(&theirs.proof, &proof(&info.token, "daemon", &mine, &theirs.nonce)) {
            return Ok(None);
        }
        stream.get_ref().set_read_timeout(None)?;
        Ok(Some(Connection { stream, token: proof(&info.token, "command", &mine, &theirs.nonce), port: info.port }))
    }

    /// Sends the request and waits for the answer, however long it takes.
    pub fn request(mut self, cmd: &str, args: HashMap<String, String>) -> Result<Response> {
        let req = Request { token: self.token, cmd: cmd.to_string(), args };
        self.stream.get_mut().write_all(format!("{}\n", serde_json::to_string(&req)?).as_bytes())?;
        let mut line = String::new();
        self.stream.read_line(&mut line)?;
        serde_json::from_str(&line).map_err(|_| anyhow!("the daemon gave no valid answer"))
    }
}

/// The daemon's side: reads a request of somebody who knows the token.
pub async fn receive(read: &mut (impl AsyncBufRead + Unpin), write: &mut (impl AsyncWrite + Unpin), token: &str) -> Result<Request> {
    let reading = async {
        let mut line = String::new();
        read.read_line(&mut line).await?;
        // A command before 0.6.2 sends its request, with the token, at once.
        if let Ok(req) = serde_json::from_str::<Request>(&line) {
            return anyhow::Ok((req, token.to_string()));
        }
        let theirs: Hello = serde_json::from_str(&line).context("malformed control request")?;
        let mine = nonce();
        let answer = Proof { proof: proof(token, "daemon", &theirs.nonce, &mine), nonce: mine.clone() };
        write.write_all(format!("{}\n", serde_json::to_string(&answer)?).as_bytes()).await?;
        line.clear();
        read.read_line(&mut line).await?;
        let req: Request = serde_json::from_str(&line).context("malformed control request")?;
        Ok((req, proof(token, "command", &theirs.nonce, &mine)))
    };
    let (req, expected) = tokio::time::timeout(HELLO_TIMEOUT, reading).await.map_err(|_| anyhow!("a control connection said nothing"))??;
    if !same(&req.token, &expected) {
        bail!("wrong control token");
    }
    Ok(req)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    const TOKEN: &str = "00112233445566778899aabbccddeeff";

    fn info(port: u16) -> DaemonInfo {
        DaemonInfo { port, token: TOKEN.into(), pid: std::process::id(), proves: true, version: VERSION.into() }
    }

    #[test]
    fn a_daemon_of_an_earlier_version_is_noticed() {
        let outdated = |version: &str| DaemonInfo { version: version.into(), ..info(1) }.outdated();
        assert!(outdated("") && outdated("0.6.1") && outdated("0.5.10"));
        assert!(!outdated(VERSION) && !outdated("99.0.0"));
        let old: DaemonInfo = serde_json::from_str("{\"port\":1,\"token\":\"x\",\"pid\":2}").unwrap();
        assert!(old.outdated() && !old.proves);
    }

    /// Answers one connection with `answer` and returns all it was sent.
    fn listener(answer: impl Fn(&str) -> String + Send + 'static) -> (u16, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let heard = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut stream = BufReader::new(stream);
            let mut heard = String::new();
            loop {
                let mut line = String::new();
                if stream.read_line(&mut line).unwrap_or(0) == 0 {
                    return heard;
                }
                heard.push_str(&line);
                let _ = stream.get_mut().write_all(answer(&line).as_bytes());
            }
        });
        (port, heard)
    }

    #[test]
    fn a_program_that_took_the_port_is_told_nothing() {
        let guess = |line: &str| {
            let hello: Hello = serde_json::from_str(line).unwrap_or(Hello { nonce: String::new() });
            format!("{}\n", serde_json::to_string(&Proof { nonce: nonce(), proof: proof("another token", "daemon", &hello.nonce, "") }).unwrap())
        };
        let ready_made = |_: &str| "{\"ok\":true,\"text\":\"all is well\"}\n".to_string();
        for (port, heard) in [listener(guess), listener(ready_made), listener(str::to_string)] {
            assert!(Connection::open(&info(port)).unwrap().is_none());
            let heard = heard.join().unwrap();
            assert!(heard.lines().count() == 1 && !heard.contains(TOKEN), "{heard}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_file_of_a_daemon_that_is_gone_leads_nowhere() {
        let mut gone = std::process::Command::new("true").spawn().unwrap();
        gone.wait().unwrap();
        // Somebody took the port and says nothing.
        for proves in [false, true] {
            let (port, _heard) = listener(|_| String::new());
            assert!(Connection::open(&DaemonInfo { pid: gone.id(), proves, ..info(port) }).unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn a_command_and_a_daemon_with_the_same_token_find_each_other() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let send = |info: DaemonInfo| {
            std::thread::spawn(move || {
                let args = HashMap::from([("text".to_string(), "x".repeat(200_000))]);
                Connection::open(&info).unwrap().map(|c| c.request("remember", args).unwrap().text)
            })
        };
        let serve = async || {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let req = receive(&mut tokio::io::BufReader::new(read), &mut write, TOKEN).await;
            if let Ok(req) = &req {
                let text = format!("{} {}", req.cmd, req.args["text"].len());
                write.write_all(format!("{}\n", serde_json::to_string(&Response { ok: true, text }).unwrap()).as_bytes()).await.unwrap();
            }
            req.map(|_| ()).map_err(|e| e.to_string())
        };
        // This version, and a command of the version before.
        for proves in [true, false] {
            let command = send(DaemonInfo { proves, ..info(port) });
            assert_eq!(serve().await, Ok(()));
            assert_eq!(command.join().unwrap().as_deref(), Some("remember 200000"));
        }
        // Somebody who does not know the token.
        let mut stranger = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stranger.write_all(b"{\"token\":\"guess\",\"cmd\":\"status\"}\n").unwrap();
        assert_eq!(serve().await, Err("wrong control token".to_string()));
    }
}
