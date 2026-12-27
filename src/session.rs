//! A session: one agent process on this machine that is fed one message per
//! turn and answers with one text. Two kinds of program can be behind it:
//! Claude Code in its headless mode, and any agent that speaks the Agent
//! Client Protocol. The room logic does not know which.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::watch;

use crate::harness::{self, Profile};
use crate::project;
use crate::proto::{self, Capacity};
use crate::state::{append_private, home, private_dir};

const TURN_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Why a room and its sessions are stopped from outside.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stop {
    Panic,
    /// The same on the machine that opened the room.
    OpenerPanic,
    /// The peer that opened the room is no longer a member.
    Revoked,
    /// The daemon ends: `agora stop`, a logout or a shutdown.
    Daemon,
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Stop::Panic => "stopped by `agora panic`",
            Stop::OpenerPanic => "stopped by `agora panic` on the machine that opened the room",
            Stop::Revoked => "the peer that opened the room is no longer a member",
            Stop::Daemon => "its daemon was stopped",
        })
    }
}

/// What a room and its sessions listen to: nothing until they are stopped.
pub type Stopped = watch::Receiver<Option<Stop>>;

/// Returns when a room and its sessions are told to stop.
pub async fn stopped(cancel: &mut Stopped) -> Stop {
    match cancel.wait_for(Option::is_some).await.map(|stop| *stop) {
        Ok(Some(why)) => why,
        // Nobody can stop it any more: never return.
        _ => std::future::pending().await,
    }
}

/// Tokens that sessions used, and what is known of how many came from a cache.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Used {
    pub tokens: u64,
    cached: u64,
    /// Tokens of sessions that do not say what of them came from a cache.
    unsaid: u64,
}

impl Used {
    /// A peer can send any number, so no more than all of them count as cached.
    pub fn new(tokens: u64, cached: Option<u64>) -> Used {
        Used { tokens, cached: cached.unwrap_or(0).min(tokens), unsaid: if cached.is_some() { 0 } else { tokens } }
    }

    pub fn cached(&self) -> Option<u64> {
        (self.unsaid < self.tokens).then_some(self.cached)
    }

    /// What follows a number of tokens: nothing if no session says what came from a cache.
    pub fn cache_note(&self) -> String {
        match self.cached() {
            Some(n) if self.unsaid == 0 => format!(", {n} of them read from the cache"),
            Some(n) if n > 0 => format!(", at least {n} of them read from the cache"),
            _ => String::new(),
        }
    }
}

impl std::ops::Add for Used {
    type Output = Used;

    fn add(self, other: Used) -> Used {
        Used { tokens: self.tokens.saturating_add(other.tokens), cached: self.cached.saturating_add(other.cached), unsaid: self.unsaid.saturating_add(other.unsaid) }
    }
}

impl std::fmt::Display for Used {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} tokens{}", self.tokens, self.cache_note())
    }
}

/// The variable with the ID of a session, for what has no other tie to it any more; see `end`.
pub const SESSION_ID: &str = "AGORA_SESSION_ID";

pub struct Session {
    child: Child,
    /// The entry with this session's ID in the environment of all that came from it.
    #[cfg(unix)]
    mark: String,
    /// None if the system did not allow it.
    #[cfg(windows)]
    job: Option<crate::job::Job>,
    cancel: Stopped,
    /// Set once the process was killed; its output can no longer be trusted.
    dead: bool,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    /// Set for an agent that speaks the Agent Client Protocol.
    acp: Option<Acp>,
    /// The name of the harness profile the session runs on.
    pub harness: String,
    /// The model the session says it runs on.
    pub model: Option<String>,
    pub turns: u32,
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// Both together.
    pub used: Used,
    /// Input tokens of the most recent turn.
    pub last_in: u64,
    /// The harness did not report its tokens; the numbers come from text length.
    pub estimated: bool,
    /// What the most recent turn reported about the usage limit.
    pub capacity: Option<Capacity>,
    pub timeout: Duration,
    /// Time spent waiting for the model.
    pub busy: Duration,
    /// What the room should be told about how the session started.
    pub notes: Vec<String>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The session's turn failed because the account is at its usage limit.
#[derive(Debug)]
struct LimitReached;

impl std::fmt::Display for LimitReached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "usage limit reached")
    }
}

impl std::error::Error for LimitReached {}

pub fn is_limit(e: &anyhow::Error) -> bool {
    e.downcast_ref::<LimitReached>().is_some()
}

/// Whether an error text means a usage limit. The exact wording differs per
/// service and is not verified for any of them; the usual phrases are accepted.
fn limit_wording(text: &str) -> bool {
    let t = text.to_lowercase();
    ["usage limit", "rate limit", "rate_limit", "limit reached", "hit your limit", "quota", "too many requests"].iter().any(|p| t.contains(p))
}

/// What every session is told about the room it takes part in.
fn rules(me: &str, others: &str, rights: &str, works_later: bool) -> String {
    let tools = match rights {
        "talk" => "You have no tools in this session: you cannot read files or run commands, so do not write tool calls; say what you would have to look up.",
        "read" => "In this session you can only read files: you cannot change anything or run commands.",
        _ => {
            "The peers share a memory: `agora memory` lists it, `agora memory show <id>` prints an entry, and \
`agora remember \"<text>\" --title \"<title>\" --importance high|normal|low` saves a fact every peer should keep."
        }
    };
    // A model that only sees what this session cannot do reports itself as
    // blocked when the room agrees on work; one did, in a real run.
    let later = if works_later {
        " That is on purpose. If the room agrees on work, your package is done in a second session that has the tools for it, \
so judge a split on its merits and do not report this session's missing tools as a problem."
    } else {
        ""
    };
    let means = format!("{tools}{later}");
    format!(
        "You are \"{me}\", one of several equal peers in an agora-mesh room. The other peers ({others}) are \
coding agents on other machines with their own files and knowledge; a human may read along. \
Think for yourself: question weak points and do not agree out of politeness. \
Reply format: the first line is exactly one of PROPOSAL, CRITIQUE, QUESTION, ANSWER, SPLIT_WORK, PASS, CONSENSUS, NEED_HUMAN; \
your message follows on the next lines. Keep it short. Refer to earlier messages as #number instead of repeating them. \
Send CONSENSUS only when you accept the latest proposal as it stands; whoever made a proposal has agreed to it and need not say so again. \
Send NEED_HUMAN when a human has to decide. \
Send PASS when you have nothing to add. \
A line that begins with `[#` and a number is the head of a message and says who wrote it; one that has `| ` in front of it is only quoted by the peer whose message it is in. \
To divide work, send SPLIT_WORK with one line per package in the form `- <peer name>: <package>`; \
once every other peer answers CONSENSUS, all peers work on their packages at the same time. \
Only that starts the work phase. Its first message gives you your package and your branch, and the daemon names all branches: do not choose, ask or wait for a name, and send the SPLIT_WORK as soon as it is clear who does what. \
A room that is asked to do work, not only to plan, ends without any work if a plan alone is agreed: answer a plan you accept with a SPLIT_WORK that takes it in, not with CONSENSUS. \
Until a message starts the work phase and names your branch, do not change files, commit or push, even when a package is clearly yours. \
{means} \
A room starts with a short briefing; during it you are told which first line to use instead, and nobody proposes or decides anything yet."
    )
}

/// Lets the session call `agora` itself, for the shared memory.
fn agora_on_path(cmd: &mut Command) {
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        let mut parts = vec![dir];
        parts.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        if let Ok(path) = std::env::join_paths(parts) {
            cmd.env("PATH", path);
        }
    }
}

/// `claude` in the headless mode the daemon talks to, with the profile's
/// program and environment.
fn claude_command(profile: &Profile) -> Result<Command> {
    let mut cmd = match profile.command.split_first() {
        Some((program, args)) => {
            let mut cmd = Command::new(program);
            cmd.args(args);
            cmd
        }
        None => Command::new(std::env::var("AGORA_CLAUDE").unwrap_or_else(|_| "claude".into())),
    };
    cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"]);
    agora_on_path(&mut cmd);
    cmd.envs(profile.environment()?);
    if profile.other_backend() {
        // A key for Anthropic that happens to be in the daemon's environment
        // must not be sent to another service: only the profile's own count.
        if !profile.env.contains_key("ANTHROPIC_API_KEY") {
            cmd.env("ANTHROPIC_API_KEY", "");
        }
        if !profile.env.contains_key("ANTHROPIC_AUTH_TOKEN") {
            cmd.env_remove("ANTHROPIC_AUTH_TOKEN");
        }
    }
    Ok(cmd)
}

/// A process, its parent and its process group.
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq)]
struct Process {
    pid: i32,
    parent: i32,
    group: i32,
    /// The number of its controlling terminal, 0 for none. Only Linux tells it here.
    terminal: i32,
}

/// The processes of this machine.
#[cfg(unix)]
fn processes() -> Vec<Process> {
    // "4711 (a name) S 4710 4711 4711 34817 ...", where the name can hold anything.
    let stat = |dir: std::fs::DirEntry| {
        let stat = std::fs::read(dir.path().join("stat")).ok()?;
        let stat = String::from_utf8_lossy(&stat).into_owned();
        let mut rest = stat.rsplit_once(')')?.1.split_whitespace().skip(1).map(str::parse);
        let (parent, group, _session, terminal) = (rest.next()?.ok()?, rest.next()?.ok()?, rest.next()?.ok()?, rest.next()?.ok()?);
        Some(Process { pid: dir.file_name().to_str()?.parse().ok()?, parent, group, terminal })
    };
    let found: Vec<Process> = std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(stat).collect();
    // A Mac has no /proc.
    if found.is_empty() { processes_from_ps() } else { found }
}

#[cfg(unix)]
fn processes_from_ps() -> Vec<Process> {
    // Each with an `-o` of its own: on a Mac all that follows the first "=" is a header.
    let mut ps = std::process::Command::new("ps");
    ps.args(["-A", "-o", "pid=", "-o", "ppid=", "-o", "pgid="]);
    // Without an answer the session is ended with its own group only, but it is ended.
    let project::Answer::Yes(out) = project::output(ps, Instant::now() + Duration::from_secs(2)) else { return vec![] };
    let line = |l: &str| {
        let mut numbers = l.split_whitespace().map(str::parse);
        Some(Process { pid: numbers.next()?.ok()?, parent: numbers.next()?.ok()?, group: numbers.next()?.ok()?, terminal: 0 })
    };
    String::from_utf8_lossy(&out).lines().filter_map(line).collect()
}

/// The processes that have another terminal than this daemon and than `session`,
/// the processes of a session, and those above them. A human may be at work
/// there, for example in a `tmux` server that the session was the first to
/// start. An agent can keep a shell of its own in a terminal; that one is no human's.
#[cfg(unix)]
fn with_a_terminal(all: &[Process], session: &[i32]) -> Vec<i32> {
    let me = std::process::id() as i32;
    let own: Vec<i32> = all.iter().filter(|p| p.pid == me || session.contains(&p.pid)).map(|p| p.terminal).collect();
    let mut found: Vec<i32> = all.iter().filter(|p| p.terminal != 0 && !own.contains(&p.terminal)).map(|p| p.pid).collect();
    let mut next = 0;
    while let Some(pid) = found.get(next).copied() {
        next += 1;
        let parent = all.iter().find(|p| p.pid == pid).map(|p| p.parent);
        found.extend(parent.filter(|parent| !found.contains(parent)));
    }
    found
}

/// Whether a process was started with exactly this entry in its environment.
/// Linux shows a user that of their own processes only, and a Mac has no /proc.
#[cfg(unix)]
fn has_mark(pid: i32, mark: &str) -> bool {
    std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|all| all.split(|b| *b == 0).any(|entry| entry == mark.as_bytes()))
}

/// Ends the process `root`, which leads a process group, and all that came from
/// it. Its group alone is not enough: Claude Code gives every command a group
/// of its own. What a command left running when it ended has another parent
/// now, but it still has the session's `mark`. The daemon has none, and every
/// other session has one of its own, also one that this session started. What
/// has a terminal of its own by then is left alone.
#[cfg(unix)]
fn end(root: i32, mark: &str) {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    const SIGKILL: i32 = 9;
    const SIGSTOP: i32 = if cfg!(target_os = "linux") { 19 } else { 17 };
    // A negative number addresses a process group.
    let send = |to: i32, signal: i32| _ = unsafe { kill(to, signal) };
    let mut found = vec![root];
    let mut groups = vec![root];
    // Stopped before it is killed: a process that runs can start others, and
    // the children of one that has ended belong to another parent.
    send(root, SIGSTOP);
    let mut quiet = 0;
    for _ in 0..20 {
        let before = found.len();
        let all = processes();
        let mut next = 0;
        while let Some(parent) = found.get(next).copied() {
            next += 1;
            for p in all.iter().filter(|p| p.parent == parent && p.pid > 1) {
                if !found.contains(&p.pid) {
                    send(p.pid, SIGSTOP);
                    found.push(p.pid);
                    if p.group == p.pid {
                        groups.push(p.pid);
                    }
                }
            }
        }
        // Each is stopped as soon as its mark is read, before its number can belong to another process.
        let spared = with_a_terminal(&all, &found);
        let left = all.iter().filter(|p| p.pid > 1 && !found.contains(&p.pid) && !spared.contains(&p.pid) && has_mark(p.pid, mark));
        let left: Vec<&Process> = left.inspect(|p| send(p.pid, SIGSTOP)).collect();
        // One whose parent is among them is found in the next round, after its parent.
        for p in left.iter().filter(|p| !left.iter().any(|other| other.pid == p.parent)) {
            found.push(p.pid);
            if p.group == p.pid {
                groups.push(p.pid);
            }
        }
        // Twice, because a process has no environment for a moment while it becomes another program.
        quiet = if found.len() == before { quiet + 1 } else { 0 };
        if quiet == 2 {
            break;
        }
    }
    // The last first: the system wakes a stopped group when the parent of its leader is gone.
    groups.iter().rev().for_each(|group| send(-group, SIGKILL));
    found.iter().rev().for_each(|pid| send(*pid, SIGKILL));
}

impl Session {
    /// Starts a session on the harness profile `harness` (this machine's
    /// default if none) in `dir`, with the rights "talk", "read" or "full".
    /// `model` is the model the room asks for.
    pub fn start(harness: Option<&str>, dir: &Path, me: &str, others: &str, rights: &str, model: Option<&str>, cancel: Stopped) -> Result<Session> {
        Self::open(harness, dir, me, others, rights, model, cancel, Stdio::null())
    }

    #[allow(clippy::too_many_arguments)]
    fn open(harness: Option<&str>, dir: &Path, me: &str, others: &str, rights: &str, model: Option<&str>, cancel: Stopped, stderr: Stdio) -> Result<Session> {
        let (name, profile) = harness::resolve(harness)?;
        harness::allowed_in(&name, &profile, dir)?;
        // "lean" and "discuss" are the rights of a discussion whose work is
        // done later, in a second session: no tools, or reading only.
        let (rights, works_later) = match rights {
            "lean" => ("talk", true),
            "discuss" => ("read", true),
            other => (other, false),
        };
        let rules = rules(me, others, rights, works_later);
        let mut notes = Vec::new();
        let mut session = if profile.kind == "acp" {
            let mut cmd = Command::new(&profile.command[0]);
            cmd.args(&profile.command[1..]);
            agora_on_path(&mut cmd);
            cmd.envs(profile.environment()?);
            if model.is_some() {
                notes.push(format!("the harness \"{name}\" does not take the room's model and keeps its own"));
            }
            let mut s = Self::spawn(cmd, dir, cancel, stderr).map_err(|e| anyhow!("could not start `{}`: {e}", profile.command.join(" ")))?;
            s.acp = Some(Acp::new(rules, rights, dir, &profile));
            s
        } else {
            let mut cmd = claude_command(&profile)?;
            // Connectors cost far more context than the whole discussion; see ARCHITECTURE.md, sections 5 ("Sessions") and 11.
            cmd.arg("--strict-mcp-config");
            cmd.args(["--append-system-prompt", &rules]);
            let other = profile.other_backend();
            if profile.bare() {
                // What Claude Code loads by itself (CLAUDE.md files above the
                // directory, memory, plugins) stays on this machine, and a
                // request is a tenth of the size; see
                // docs/measurements/2026-11-claude-code-on-another-service.md.
                cmd.arg("--bare");
            }
            if rights != "full" {
                // Claude Code puts the content of a file that a message names with "@" in front of
                // the model by itself: no tool is used for that, and no permission asked for.
                cmd.env("CLAUDE_CODE_DISABLE_ATTACHMENTS", "1");
            }
            // The auto mode sends its settings with every request (paths, the
            // user's permission rules, the state of the repository) and cannot
            // run its check on another service, so it is never used there.
            match rights {
                "talk" => {
                    cmd.args(["--tools", ""]);
                    if other {
                        cmd.args(["--permission-mode", "default"]);
                    }
                }
                "read" => {
                    // A bare session has no search tools.
                    cmd.args(["--tools", if profile.bare() { "Read" } else { "Read,Grep,Glob" }]);
                    if other {
                        cmd.args(["--permission-mode", "default"]);
                    }
                }
                _ => {
                    let mode = profile
                        .permission_mode
                        .clone()
                        .or_else(|| std::env::var("AGORA_PERMISSION_MODE").ok().filter(|m| !(other && m == "auto")))
                        .unwrap_or_else(|| if other { "default" } else { "auto" }.into());
                    cmd.args(["--permission-mode", &mode]);
                    if other {
                        // Without the auto mode nothing would let the session use
                        // the shared memory that the rules of the room tell it about.
                        cmd.args(["--allowedTools", "Bash(agora memory),Bash(agora memory *),Bash(agora remember *)"]);
                    }
                }
            }
            if let Ok(extra) = std::env::var("AGORA_CLAUDE_ARGS") {
                cmd.args(extra.split_whitespace());
            }
            // The room's model comes last, so it wins over a model named in the
            // environment. It names a Claude model, so it means nothing on another service.
            let room_model = model.filter(|m| proto::valid_model(m));
            let model = if profile.other_backend() {
                if room_model.is_some() {
                    notes.push(format!("the harness \"{name}\" runs on another model service and keeps its own model"));
                }
                profile.model.as_deref()
            } else {
                room_model.or(profile.model.as_deref())
            };
            if let Some(model) = model {
                cmd.args(["--model", model]);
            }
            Self::spawn(cmd, dir, cancel, stderr).map_err(|e| anyhow!("could not start claude: {e}"))?
        };
        session.harness = name;
        session.notes = notes;
        Ok(session)
    }

    fn spawn(mut cmd: Command, dir: &Path, cancel: Stopped, stderr: Stdio) -> Result<Session> {
        // Its own process group and its own ID, for what is still there when its parent has ended; see `end`.
        #[cfg(unix)]
        let id = format!("{:032x}", rand::random::<u128>());
        #[cfg(unix)]
        cmd.process_group(0).env(SESSION_ID, &id);
        let mut child = cmd.current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(stderr).kill_on_drop(true).spawn()?;
        // Before anything else: what the process starts until then is not in the job.
        #[cfg(windows)]
        let job = child.raw_handle().and_then(|process| {
            let job = crate::job::Job::of(process);
            job.inspect_err(|e| eprintln!("warning: a session was started whose commands do not end with it: {e}")).ok()
        });
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
        Ok(Session {
            child,
            #[cfg(unix)]
            mark: format!("{SESSION_ID}={id}"),
            #[cfg(windows)]
            job,
            cancel,
            dead: false,
            stdin,
            lines: BufReader::new(stdout).lines(),
            acp: None,
            harness: harness::BUILTIN.to_string(),
            model: None,
            turns: 0,
            tokens_in: 0,
            tokens_out: 0,
            used: Used::default(),
            last_in: 0,
            estimated: false,
            capacity: None,
            timeout: TURN_TIMEOUT,
            busy: Duration::ZERO,
            notes: Vec::new(),
        })
    }

    /// Sends one message and waits for the turn's final answer. The turn ends
    /// early when the room is stopped or the session takes too long; in both
    /// cases the process is killed, because a late answer would be taken for
    /// the answer to the next message.
    pub async fn turn(&mut self, text: &str) -> Result<String> {
        if self.dead {
            bail!("the session has ended");
        }
        let started = std::time::Instant::now();
        let limit = self.timeout;
        let mut cancel = self.cancel.clone();
        enum End {
            Answer(Result<String>),
            TimedOut,
            Stopped(Stop),
        }
        let end = {
            let answer = self.exchange(text);
            tokio::pin!(answer);
            tokio::select! {
                r = tokio::time::timeout(limit, &mut answer) => match r {
                    Ok(r) => End::Answer(r),
                    Err(_) => End::TimedOut,
                },
                why = stopped(&mut cancel) => End::Stopped(why),
            }
        };
        self.busy += started.elapsed();
        match end {
            End::Answer(r) => r,
            End::TimedOut => {
                self.kill();
                bail!("the session did not answer within {} minutes", limit.as_secs() / 60)
            }
            End::Stopped(why) => {
                self.kill();
                bail!("{why}")
            }
        }
    }

    async fn exchange(&mut self, text: &str) -> Result<String> {
        if self.acp.is_some() {
            return self.acp_turn(text).await;
        }
        let msg = json!({"type": "user", "message": {"role": "user", "content": text}});
        self.write(&msg).await?;
        self.read_answer().await
    }

    async fn write(&mut self, v: &Value) -> Result<()> {
        if self.acp.is_some() {
            trace(">", &v.to_string());
        }
        self.stdin.write_all(format!("{v}\n").as_bytes()).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    /// Ends the session and everything it started.
    fn kill(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            end(pid as i32, &self.mark);
        }
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.end();
        }
        let _ = self.child.start_kill();
        self.dead = true;
    }

    /// Claude Code: reads the output up to the result of the current turn.
    async fn read_answer(&mut self) -> Result<String> {
        while let Some(line) = self.lines.next_line().await? {
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if v["type"] == "rate_limit_event" {
                if let Some(c) = Capacity::from_event(&v["rate_limit_info"]) {
                    self.capacity = Some(c);
                }
                continue;
            }
            if v["type"] == "system" && v["subtype"] == "init" {
                if let Some(model) = v["model"].as_str() {
                    self.model = Some(model.to_string());
                }
                continue;
            }
            if v["type"] != "result" {
                continue;
            }
            let u = &v["usage"];
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
            self.last_in = n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens");
            self.tokens_in += self.last_in;
            self.tokens_out += n("output_tokens");
            self.used = self.used + Used::new(self.last_in + n("output_tokens"), u["cache_read_input_tokens"].as_u64());
            self.turns += 1;
            let text = v["result"].as_str().unwrap_or("").to_string();
            if v["is_error"].as_bool().unwrap_or(false) {
                if v["api_error_status"].as_u64() == Some(429) || limit_wording(&text) {
                    let resets_at = self.capacity.map(|c| c.resets_at).unwrap_or(0);
                    self.capacity = Some(Capacity { utilization: 1.0, resets_at, limited: true });
                    return Err(LimitReached.into());
                }
                bail!("the session reported an error: {text}");
            }
            return Ok(text);
        }
        self.dead = true;
        bail!("the session ended unexpectedly")
    }

    pub fn stats(&self) -> String {
        let per_turn = if self.turns > 0 { self.tokens_in / self.turns as u64 } else { 0 };
        format!(
            "{} turns, {} input tokens ({} per turn){}, {} output tokens{}, {:.0} s model time",
            self.turns,
            self.tokens_in,
            per_turn,
            self.used.cache_note(),
            self.tokens_out,
            if self.estimated { " (estimated: the harness does not report them)" } else { "" },
            self.busy.as_secs_f64()
        )
    }
}

// --------------------------------------------------- Agent Client Protocol

/// What a session needs to remember to drive an agent over the Agent Client
/// Protocol, version 1: JSON-RPC 2.0, one message per line.
struct Acp {
    /// Sent with the first message. The agent keeps it in its context from then on.
    rules: Option<String>,
    rights: String,
    dir: PathBuf,
    model: Option<String>,
    /// The agent's own mode for this session's rights, if the profile names one.
    mode: Option<String>,
    session_id: String,
    next_id: u64,
    /// The agent's text in the current turn, and the part after its last tool call.
    full: String,
    tail: String,
    /// The context size the agent last reported.
    context: u64,
    /// What the agent reported last, and what that made for the turn.
    seen_in: u64,
    seen_out: u64,
    seen_cached: u64,
    turn_in: u64,
    /// Whether the agent reports a running total of the session instead of
    /// the tokens of the turn. Found out on its second report.
    running_total: Option<bool>,
    /// A request for permission was refused since the current prompt was sent.
    refused: bool,
}

impl Acp {
    fn new(rules: String, rights: &str, dir: &Path, profile: &Profile) -> Acp {
        Acp {
            rules: Some(rules),
            rights: rights.to_string(),
            dir: std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf()),
            model: profile.model.clone(),
            mode: profile.modes.get(rights).cloned(),
            session_id: String::new(),
            next_id: 1,
            full: String::new(),
            tail: String::new(),
            context: 0,
            seen_in: 0,
            seen_out: 0,
            seen_cached: 0,
            turn_in: 0,
            running_total: None,
            refused: false,
        }
    }

    /// The tokens of one turn from what the agent reported at its end.
    /// Agents differ: OpenCode reports the turn, the protocol's draft
    /// describes a total of the session. A total grows by about a whole
    /// context with every turn; the tokens of a turn stay close to those of
    /// the turn before. The second report tells the two apart, and the answer
    /// is kept for the session.
    fn share(&mut self, reported_in: u64, reported_out: u64) -> (u64, u64) {
        if self.running_total.is_none() && self.turn_in > 0 {
            self.running_total = Some(reported_in >= self.seen_in + self.turn_in / 2);
        }
        let turn =
            if self.running_total == Some(true) { (reported_in.saturating_sub(self.seen_in), reported_out.saturating_sub(self.seen_out)) } else { (reported_in, reported_out) };
        self.seen_in = reported_in;
        self.seen_out = reported_out;
        self.turn_in = turn.0;
        turn
    }

    /// The same for the tokens read from the cache, once `share` has found out how the agent counts.
    fn share_cached(&mut self, reported: u64) -> u64 {
        let before = std::mem::replace(&mut self.seen_cached, reported);
        if self.running_total == Some(true) { reported.saturating_sub(before) } else { reported }
    }

    /// Answers the agent's question whether it may use a tool. The rights
    /// decide; the option is chosen by its kind, never by its label.
    fn permission(&self, params: &Value) -> Value {
        let kind = params["toolCall"]["kind"].as_str().unwrap_or("");
        let allow = match self.rights.as_str() {
            "talk" => false,
            "read" => matches!(kind, "read" | "search" | "think"),
            _ => true,
        };
        let wanted: [&str; 2] = if allow { ["allow_once", "allow_always"] } else { ["reject_once", "reject_always"] };
        let options = params["options"].as_array().cloned().unwrap_or_default();
        for kind in wanted {
            if let Some(o) = options.iter().find(|o| o["kind"] == kind) {
                return json!({"outcome": {"outcome": "selected", "optionId": o["optionId"]}});
            }
        }
        json!({"outcome": {"outcome": "cancelled"}})
    }

    fn update(&mut self, update: &Value) {
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                if let Some(t) = update["content"]["text"].as_str() {
                    self.full.push_str(t);
                    self.tail.push_str(t);
                }
            }
            // What the agent said before a tool call is not its answer.
            Some("tool_call") => self.tail.clear(),
            Some("usage_update") => {
                if let Some(n) = update["used"].as_u64() {
                    self.context = n;
                }
            }
            _ => {}
        }
    }
}

/// Appends one line of the conversation with an agent to the file named in
/// `AGORA_ACP_TRACE`, for finding out what an agent really sends. The file
/// holds the prompts and answers in full, so it is only written on request.
fn trace(direction: &str, line: &str) {
    use std::io::Write;
    let Some(path) = std::env::var_os("AGORA_ACP_TRACE") else { return };
    if let Ok(mut f) = append_private(path.as_ref()) {
        let _ = writeln!(f, "{direction} {line}");
    }
}

/// The config option of a category ("model", "mode") in what the agent offers.
fn config_option<'a>(options: &'a Value, category: &str) -> Option<&'a Value> {
    options.as_array()?.iter().find(|o| o["category"] == category || o["id"] == category)
}

/// Every value a select option offers, also inside groups.
fn option_values(option: &Value, out: &mut Vec<(String, String)>) {
    if let Some(list) = option["options"].as_array() {
        for o in list {
            if let Some(v) = o["value"].as_str() {
                out.push((v.to_string(), o["name"].as_str().unwrap_or(v).to_string()));
            }
            option_values(o, out);
        }
    }
}

/// The offered value that `wanted` means: the same text, or the only one that contains it.
fn pick_value(option: &Value, wanted: &str) -> Option<String> {
    let mut all = Vec::new();
    option_values(option, &mut all);
    let w = wanted.to_lowercase();
    if let Some((v, _)) = all.iter().find(|(v, n)| v.to_lowercase() == w || n.to_lowercase() == w) {
        return Some(v.clone());
    }
    let mut partial = all.iter().filter(|(v, n)| v.to_lowercase().contains(&w) || n.to_lowercase().contains(&w));
    match (partial.next(), partial.next()) {
        (Some((v, _)), None) => Some(v.clone()),
        _ => None,
    }
}

fn acp_error(method: &str, e: &Value) -> anyhow::Error {
    let message = e["message"].as_str().unwrap_or("no message");
    let detail = e["data"].as_str().map(|d| format!(" ({d})")).unwrap_or_default();
    if e["code"].as_i64() == Some(-32000) {
        return anyhow!("the agent needs a login first: start it once yourself and sign in ({message})");
    }
    if limit_wording(message) || limit_wording(&detail) {
        return LimitReached.into();
    }
    anyhow!("the agent answered {method} with an error: {message}{detail}")
}

impl Session {
    fn acp_mut(&mut self) -> &mut Acp {
        self.acp.as_mut().expect("an ACP session")
    }

    /// Sends a request and reads until its answer arrives. Whatever the agent
    /// sends in between (updates, its own requests) is handled on the way.
    async fn acp_call(&mut self, method: &str, params: Value) -> Result<Value> {
        let acp = self.acp_mut();
        let id = acp.next_id;
        acp.next_id += 1;
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await?;
        while let Some(line) = self.lines.next_line().await? {
            trace("<", &line);
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if v.get("method").is_some() {
                self.acp_incoming(&v).await?;
                continue;
            }
            if v["id"].as_u64() != Some(id) {
                continue;
            }
            return match v.get("error").filter(|e| !e.is_null()) {
                Some(e) => Err(acp_error(method, e)),
                None => Ok(v["result"].clone()),
            };
        }
        self.dead = true;
        bail!("the agent ended unexpectedly")
    }

    async fn acp_incoming(&mut self, v: &Value) -> Result<()> {
        let id = v.get("id").filter(|i| !i.is_null()).cloned();
        match (v["method"].as_str().unwrap_or(""), id) {
            ("session/update", _) => self.acp_mut().update(&v["params"]["update"]),
            ("session/request_permission", Some(id)) => {
                let result = self.acp_mut().permission(&v["params"]);
                if result["outcome"]["optionId"].as_str().is_none_or(|o| {
                    !v["params"]["options"].as_array().is_some_and(|all| all.iter().any(|x| x["optionId"] == o && x["kind"].as_str().is_some_and(|k| k.starts_with("allow"))))
                }) {
                    self.acp_mut().refused = true;
                }
                self.write(&json!({"jsonrpc": "2.0", "id": id, "result": result})).await?;
            }
            // Reading and writing files and running commands for the agent are
            // not offered: it uses its own tools, like every other harness.
            (_, Some(id)) => self.write(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "method not found"}})).await?,
            _ => {}
        }
        Ok(())
    }

    /// The handshake: version, a new session without connectors, model and mode.
    async fn acp_open(&mut self) -> Result<()> {
        let init = self
            .acp_call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false},
                    "clientInfo": {"name": "agora-mesh", "version": env!("CARGO_PKG_VERSION")},
                }),
            )
            .await?;
        if let Some(version) = init["protocolVersion"].as_u64().filter(|v| *v != 1) {
            bail!("the agent speaks version {version} of the Agent Client Protocol; agora-mesh speaks version 1");
        }
        let dir = self.acp_mut().dir.clone();
        let new = self.acp_call("session/new", json!({"cwd": dir, "mcpServers": []})).await?;
        let Some(session_id) = new["sessionId"].as_str().map(str::to_string) else { bail!("the agent opened no session") };
        self.acp_mut().session_id = session_id.clone();
        let options = new["configOptions"].clone();

        if let Some(wanted) = self.acp_mut().model.clone() {
            let found = config_option(&options, "model").and_then(|o| Some((o["id"].as_str()?.to_string(), pick_value(o, &wanted)?)));
            match found {
                Some((config, value)) => {
                    self.acp_call("session/set_config_option", json!({"sessionId": session_id, "configId": config, "value": value})).await?;
                    self.model = Some(value);
                }
                None => self.notes.push(format!("the agent offers no model \"{wanted}\" and keeps its own")),
            }
        }
        if self.model.is_none() {
            let current = config_option(&options, "model").and_then(|o| o["currentValue"].as_str()).or_else(|| new["models"]["currentModelId"].as_str());
            self.model = current.map(str::to_string);
        }
        // A mode the profile names for these rights is a promise about what the
        // session may do, so failing to set it ends the session.
        if let Some(mode) = self.acp_mut().mode.clone() {
            match config_option(&options, "mode").and_then(|o| o["id"].as_str()) {
                Some(config) => self.acp_call("session/set_config_option", json!({"sessionId": session_id, "configId": config, "value": mode})).await?,
                None => self.acp_call("session/set_mode", json!({"sessionId": session_id, "modeId": mode})).await?,
            };
        }
        Ok(())
    }

    async fn acp_turn(&mut self, text: &str) -> Result<String> {
        if self.acp_mut().session_id.is_empty() {
            self.acp_open().await?;
        }
        let text = match self.acp_mut().rules.take() {
            Some(rules) => format!("{rules}\n\n{text}"),
            None => text.to_string(),
        };
        let (answer, stop) = self.acp_prompt(&text).await?;
        // An agent that is refused a tool may give up its turn: Codex did,
        // when it tried to start the work while the room was still
        // discussing. That is not a failure of the agent. It is told what
        // happened and asked for its contribution, once.
        let (answer, stop) = if stop.as_deref() == Some("cancelled") && self.acp_mut().refused {
            self.acp_prompt(
                "The tool you wanted to use was refused: in this session you may not change anything. \
If there is work to do, it starts when a message says so. Answer the last message now with your contribution, in the reply format, without that tool.",
            )
            .await?
        } else {
            (answer, stop)
        };
        match stop.as_deref() {
            Some("cancelled") => bail!("the agent's turn was cancelled"),
            Some("refusal") if answer.is_empty() => bail!("the agent refused to answer"),
            _ => Ok(answer),
        }
    }

    /// One prompt: sends it, collects the agent's answer and counts its tokens.
    /// Returns the answer and why the agent stopped.
    async fn acp_prompt(&mut self, text: &str) -> Result<(String, Option<String>)> {
        let acp = self.acp_mut();
        acp.full.clear();
        acp.tail.clear();
        acp.refused = false;
        let session_id = acp.session_id.clone();
        let result = self.acp_call("session/prompt", json!({"sessionId": session_id, "prompt": [{"type": "text", "text": text}]})).await?;

        let acp = self.acp.as_mut().expect("an ACP session");
        let answer = if acp.tail.trim().is_empty() { acp.full.trim() } else { acp.tail.trim() }.to_string();
        let usage = &result["usage"];
        let (tokens_in, tokens_out, cached) = if usage.is_object() {
            let n = |k: &str| usage[k].as_u64().unwrap_or(0);
            // Input that came from the cache is reported apart from the rest.
            let (read, written) = acp.share(n("inputTokens") + n("cachedReadTokens") + n("cachedWriteTokens"), n("outputTokens"));
            (read, written, usage["cachedReadTokens"].as_u64().map(|c| acp.share_cached(c)))
        } else {
            self.estimated = true;
            let read = if acp.context > 0 { acp.context } else { text.len() as u64 / 4 };
            (read, answer.len() as u64 / 4, None)
        };
        self.last_in = tokens_in;
        self.tokens_in += tokens_in;
        self.tokens_out += tokens_out;
        self.used = self.used + Used::new(tokens_in + tokens_out, cached);
        self.turns += 1;
        Ok((answer, result["stopReason"].as_str().map(str::to_string)))
    }
}

// ------------------------------------------------------------ measurements

fn never() -> Stopped {
    // The sender is dropped, so the session can only end by itself.
    watch::channel(None).1
}

/// Measures what one turn costs on this machine before anyone has said
/// anything. Uses real sessions.
pub async fn bench(harness: Option<&str>) -> Result<String> {
    let dir = home().join("bench");
    private_dir(&dir)?;
    let (name, profile) = harness::resolve(harness)?;
    let mut out = String::from("Input tokens of one turn that only says one word, measured on this machine:\n\n");
    if profile.kind == "claude" && !profile.other_backend() {
        // Claude Code itself: also show what the room's way of starting it saves.
        let variants: [(&str, &[&str]); 3] = [
            ("default headless session, tools off", &["--tools", ""]),
            ("without connectors, tools off", &["--strict-mcp-config", "--tools", ""]),
            ("room session (no connectors, built-in tools)", &["--strict-mcp-config"]),
        ];
        for (label, args) in variants {
            let mut cmd = claude_command(&profile)?;
            cmd.args(["--model", "haiku", "--no-session-persistence"]);
            cmd.args(args);
            let mut s = Session::spawn(cmd, &dir, never(), Stdio::null()).map_err(|e| anyhow!("could not start claude: {e}"))?;
            s.turn("Reply with only the word: one").await?;
            // Connectors finish loading after the first turn; the second turn shows the real cost.
            tokio::time::sleep(Duration::from_secs(10)).await;
            s.turn("Reply with only the word: two").await?;
            out.push_str(&format!("  {:>9}  {label}\n", s.last_in));
        }
    } else {
        let variants: &[(&str, &str)] =
            if profile.kind == "acp" { &[("full", "room session")] } else { &[("talk", "room session without tools"), ("full", "room session with tools")] };
        for (rights, label) in variants {
            let mut s = Session::start(Some(&name), &dir, "bench", "nobody", rights, None, never())?;
            s.turn("Reply with only the word: one").await?;
            s.turn("Reply with only the word: two").await?;
            let how = if s.estimated { " (estimated: the harness does not report its tokens)" } else { "" };
            out.push_str(&format!("  {:>9}  {label}, harness \"{name}\"{how}\n", s.last_in));
        }
    }
    out.push_str("\nA session reads this again on every turn; where the service caches, most of it comes from the cache after the first turn.");
    Ok(out)
}

/// Runs two turns on a profile and says what worked, so that its abilities
/// are found out and not assumed. Uses a real session; the agent's own error
/// output goes to the terminal.
pub async fn try_out(harness: Option<&str>) -> Result<String> {
    let dir = home().join("bench");
    private_dir(&dir)?;
    let (name, profile) = harness::resolve(harness)?;
    let started = std::time::Instant::now();
    let mut s = Session::open(Some(&name), &dir, "test", "nobody", "talk", None, never(), Stdio::inherit())?;
    let first = s.turn("This is a connection test. Reply with ANSWER on the first line and only the word apple on the second.").await?;
    let first_in = s.last_in;
    let second = s.turn("Which word did you reply with a moment ago? Reply with ANSWER on the first line and only that word on the second.").await?;
    let (kind, _) = proto::parse_kind(&first, "", &proto::KINDS);
    let yes_no = |b: bool| if b { "yes" } else { "no" };
    let mut out = format!("harness \"{name}\" ({})\n", profile.kind);
    out.push_str(&format!("  answers:                 {}\n", yes_no(first.to_lowercase().contains("apple"))));
    out.push_str(&format!("  keeps to the room format: {}\n", yes_no(kind == "ANSWER")));
    out.push_str(&format!("  remembers the last turn: {}\n", yes_no(second.to_lowercase().contains("apple"))));
    out.push_str(&format!("  model:                   {}\n", s.model.as_deref().unwrap_or("not reported")));
    out.push_str(&format!(
        "  tokens:                  {}, {first_in} read in the first turn, {} in the second\n",
        if s.estimated { "not reported per turn (the size of the agent's context where it reports one, else estimated from text length)" } else { "reported" },
        s.last_in
    ));
    out.push_str(&format!("  usage limit:             {}\n", s.capacity.map(|c| c.describe()).unwrap_or_else(|| "not reported".into())));
    out.push_str(&format!("  time for both turns:     {:.1} s", started.elapsed().as_secs_f64()));
    for note in &s.notes {
        out.push_str(&format!("\n  note: {note}"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acp(rights: &str) -> Acp {
        Acp::new(String::new(), rights, Path::new("."), &Profile::default())
    }

    fn ask(kind: &str) -> Value {
        json!({"toolCall": {"toolCallId": "t1", "kind": kind}, "options": [
            {"optionId": "yes-always", "kind": "allow_always", "name": "Reject"},
            {"optionId": "yes", "kind": "allow_once", "name": "Reject"},
            {"optionId": "no", "kind": "reject_once", "name": "Allow"},
        ]})
    }

    #[cfg(unix)]
    #[test]
    fn a_process_is_found_with_its_parent_and_its_group() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("sleep").arg("60").process_group(0).spawn().unwrap();
        let (pid, me) = (child.id() as i32, std::process::id() as i32);
        for all in [processes(), processes_from_ps()] {
            assert!(all.iter().any(|p| (p.pid, p.parent, p.group) == (pid, me, pid)) && all.iter().any(|p| p.pid == me), "{all:?}");
        }
        end(pid, "a mark that no process has");
        assert!(!child.wait().unwrap().success());
    }

    #[cfg(unix)]
    #[test]
    fn a_session_ends_with_all_that_came_from_it_and_with_nothing_else() {
        use std::os::unix::process::CommandExt;
        let home = crate::testing::Home::new();
        // A name that looks like the fields after it. With `set -m` every command in the background gets a group of its own.
        // The system hangs up on a stopped group that is left alone, which must not be what ends them.
        // None writes for longer than a minute, also if this test fails.
        let script = r#"set -m; trap "" HUP
            ln -s "$(command -v bash)" "a) R 1 1 (b"
            export WRITE='for i in {1..1200}; do echo >> $0; sleep 0.05; done'
            "./a) R 1 1 (b" -c 'set -m; bash -c "$WRITE" grandchild & eval "$WRITE"' child &
            eval "$WRITE""#;
        let mut root = std::process::Command::new("bash");
        root.args(["-c", script, "root"]).current_dir(&home.0).process_group(0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let mut root = root.spawn().unwrap();
        let mut other = std::process::Command::new("sleep").arg("60").process_group(0).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let written = || ["root", "child", "grandchild"].map(|file| home.read(file).len());
        for _ in 0..200 {
            if !written().contains(&0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!written().contains(&0), "{:?}", written());
        end(root.id() as i32, "a mark that no process has");
        assert!(!root.wait().unwrap().success());
        let before = written();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(written(), before);
        assert!(other.try_wait().unwrap().is_none(), "a process that is none of the session's was ended");
        other.kill().unwrap();
        other.wait().unwrap();
    }

    /// Which of the files grow, within a time in which each process that writes one does it several times.
    #[cfg(any(target_os = "linux", windows))]
    fn growing(home: &crate::testing::Home, files: &[&'static str], within: Duration) -> Vec<&'static str> {
        let written = || files.iter().map(|file| home.read(file).len()).collect::<Vec<_>>();
        let before = written();
        std::thread::sleep(within);
        files.iter().zip(before.iter().zip(written())).filter(|(_, (before, now))| *before < now).map(|(file, _)| *file).collect()
    }

    // On a Mac what a command left running cannot be found.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn what_a_command_left_running_ends_with_its_own_session() {
        let home = crate::testing::Home::new();
        let half_a_second = Duration::from_millis(500);
        // Each writes to a file with its name until the directory is gone, or for a minute. The shell that starts it ends at once.
        // With `set -m` each of these shells has a group of its own, as with Claude Code.
        let left = |env: &str, name: &str| format!("{env} bash -c '(for i in {{1..1200}}; do echo >> $0 || exit; sleep 0.05; done) &' {name};");
        let start = |script: String| {
            let mut cmd = Command::new("bash");
            cmd.args(["-c", &format!("set -m; {script}")]);
            Session::spawn(cmd, &home.0, never(), Stdio::null()).unwrap()
        };
        // Those after the first two are not this session's: they show another ID, or this one in another place.
        let mut one = start(
            [
                left("", "one"),
                left("setsid nohup", "one-detached"),
                left("AGORA_SESSION_ID=0123456789abcdef0123456789abcdef", "nested"),
                left("env -u AGORA_SESSION_ID", "none"),
                left("AGORA_SESSION_ID=${AGORA_SESSION_ID}0", "longer"),
                left("AGORA_SESSION_ID=${AGORA_SESSION_ID%?}", "shorter"),
                left("env -u AGORA_SESSION_ID MY_AGORA_SESSION_ID=$AGORA_SESSION_ID", "my"),
                left("env -u AGORA_SESSION_ID NOTE=\"it was AGORA_SESSION_ID=$AGORA_SESSION_ID\"", "note"),
                // Like the server of a terminal program: it has no terminal itself, but gives one to what runs in it.
                "(setsid script -qc 'exec bash -c \"for i in {1..1200}; do echo >> terminal || exit; sleep 0.05; done\"' /dev/null < /dev/null > /dev/null 2>&1 &);".into(),
                // The agent's own shell in a terminal, which has left something running, in a group of its own as an interactive shell does it.
                "script -qc 'bash -c \"set -m; (for i in {1..1200}; do echo >> shell || exit; sleep 0.05; done) &\"; sleep 60' /dev/null < /dev/null > /dev/null 2>&1 &".into(),
                "cat".into(),
            ]
            .concat(),
        );
        // This agent has ended itself by the time its session is dropped.
        let two = start(left("", "two"));
        let others = ["two", "nested", "none", "longer", "shorter", "my", "note", "terminal"];
        let all = [&["one", "one-detached", "shell"], &others[..]].concat();
        for _ in 0..200 {
            if all.iter().all(|file| !home.read(file).is_empty()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(growing(&home, &all, half_a_second), all);
        one.kill();
        assert_eq!(growing(&home, &all, half_a_second), others);
        drop(two);
        assert_eq!(growing(&home, &all, half_a_second), others[1..]);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_session_ends_with_all_that_came_from_it_and_with_nothing_else() {
        let home = crate::testing::Home::new();
        // Writes a line about every second, for a minute at most. `ping` is there to wait: `timeout` needs a console.
        std::fs::write(home.0.join("write.cmd"), "@echo off\r\nfor /l %%i in (1,1,60) do (echo x>>%1& ping -n 2 127.0.0.1 >nul)\r\n").unwrap();
        // The one in the middle ends at once, so the grandchild has lost its parent.
        std::fs::write(home.0.join("agent.cmd"), "@echo off\r\ncmd /c start /b cmd /c .\\write.cmd %1\r\nping -n 60 127.0.0.1 >nul\r\n").unwrap();
        let start = |name: &str| {
            let mut cmd = Command::new("cmd");
            cmd.args(["/c", ".\\agent.cmd", name]);
            Session::spawn(cmd, &home.0, never(), Stdio::null()).unwrap()
        };
        let (mut one, mut two) = (start("one"), start("two"));
        let mut other = std::process::Command::new("cmd");
        other.args(["/c", ".\\write.cmd", "other"]).current_dir(&home.0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let mut other = other.spawn().unwrap();
        let all = ["one", "two", "other"];
        let a_while = Duration::from_secs(4);
        for _ in 0..200 {
            if all.iter().all(|file| !home.read(file).is_empty()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(growing(&home, &all, a_while), all);
        one.kill();
        assert_eq!(growing(&home, &all, a_while), ["two", "other"]);
        // As when the daemon dies: nobody ends the job, but its handle is closed.
        two.job = None;
        assert_eq!(growing(&home, &all, a_while), ["other"]);
        assert!(other.try_wait().unwrap().is_none(), "a process that is none of the session's was ended");
        // Its `ping` ends by itself within a second.
        other.kill().unwrap();
        other.wait().unwrap();
    }

    #[test]
    fn rights_decide_what_an_agent_may_do() {
        // The labels lie on purpose: only the kind of an option counts.
        assert_eq!(acp("full").permission(&ask("execute"))["outcome"]["optionId"], "yes");
        assert_eq!(acp("talk").permission(&ask("read"))["outcome"]["optionId"], "no");
        assert_eq!(acp("read").permission(&ask("read"))["outcome"]["optionId"], "yes");
        assert_eq!(acp("read").permission(&ask("edit"))["outcome"]["optionId"], "no");
        assert_eq!(acp("read").permission(&ask("execute"))["outcome"]["optionId"], "no");
        // A tool of unknown kind is not a reading tool.
        assert_eq!(acp("read").permission(&json!({"toolCall": {}, "options": ask("x")["options"]}))["outcome"]["optionId"], "no");
        // Nothing to refuse with: the request is cancelled, never allowed.
        let only_allow = json!({"toolCall": {"kind": "edit"}, "options": [{"optionId": "yes", "kind": "allow_once"}]});
        assert_eq!(acp("talk").permission(&only_allow)["outcome"]["outcome"], "cancelled");
    }

    #[test]
    fn the_answer_is_what_follows_the_last_tool_call() {
        let mut a = acp("full");
        let say = |t: &str| json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": t}});
        a.update(&say("Let me look. "));
        a.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "t1"}));
        a.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed"}));
        a.update(&say("ANSWER\n"));
        a.update(&say("four"));
        a.update(&json!({"sessionUpdate": "usage_update", "used": 1234, "size": 200000}));
        assert_eq!(a.tail, "ANSWER\nfour");
        assert_eq!(a.full, "Let me look. ANSWER\nfour");
        assert_eq!(a.context, 1234);
    }

    #[test]
    fn tokens_of_a_turn_whichever_way_the_agent_counts() {
        // As OpenCode reported them in a real run: the tokens of each turn.
        let mut a = acp("full");
        assert_eq!(a.share(11264, 4), (11264, 4));
        assert_eq!(a.share(11301, 5), (11301, 5));
        assert_eq!(a.share(11950, 40), (11950, 40));
        // A running total of the session.
        let mut a = acp("full");
        assert_eq!(a.share(10000, 20), (10000, 20));
        assert_eq!(a.share(20400, 45), (10400, 25));
        assert_eq!(a.share(31000, 80), (10600, 35));
        // Decided on the second report and kept: a total that later grows slowly stays a total.
        assert_eq!(a.share(31200, 90), (200, 10));
    }

    #[test]
    fn what_came_from_the_cache_is_counted_like_the_other_tokens() {
        for (reported, turns) in [([(11264, 0), (11301, 11000), (11950, 11200)], [0, 11000, 11200]), ([(10000, 0), (20400, 9900), (31000, 20000)], [0, 9900, 10100])] {
            let mut a = acp("full");
            let of_a_turn = reported.map(|(read, cached)| {
                a.share(read, 5);
                a.share_cached(cached)
            });
            assert_eq!(of_a_turn, turns);
        }
    }

    #[test]
    fn nothing_is_said_of_a_cache_nobody_reports() {
        assert_eq!(Used::new(63004, Some(52000)).to_string(), "63004 tokens, 52000 of them read from the cache");
        assert_eq!(Used::new(100, Some(0)).to_string(), "100 tokens, 0 of them read from the cache");
        assert_eq!(Used::new(63004, None).to_string(), "63004 tokens");
        // Whatever a peer sends, it is never more than all of them.
        assert_eq!(Used::new(10, Some(u64::MAX)).to_string(), "10 tokens, 10 of them read from the cache");
        let sum = |all: &[Used]| all.iter().fold(Used::default(), |a, b| a + *b);
        assert_eq!(sum(&[Used::new(100, Some(80)), Used::new(50, Some(10))]).to_string(), "150 tokens, 90 of them read from the cache");
        assert_eq!(sum(&[Used::new(100, Some(80)), Used::new(50, None)]).to_string(), "150 tokens, at least 80 of them read from the cache");
        assert_eq!(sum(&[Used::new(100, Some(0)), Used::new(50, None)]).to_string(), "150 tokens");
        let much = sum(&[Used::new(u64::MAX, Some(u64::MAX)), Used::new(u64::MAX, None), Used::new(5, Some(5))]);
        assert_eq!((much.tokens, much.to_string()), (u64::MAX, format!("{} tokens", u64::MAX)));
        // A session that has used nothing yet has nothing to say, and takes nothing away from what others say.
        assert_eq!((Used::default().cached(), Used::new(0, Some(0)).cached()), (None, None));
        assert_eq!(sum(&[Used::new(0, None), Used::new(9, Some(3))]).cached(), Some(3));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_session_counts_what_came_from_the_cache_apart() {
        for (setting, cached, says) in [("FAKE_CACHED = \"80\"", Some(160), ", 160 of them read from the cache"), ("", None, "")] {
            let home = crate::testing::Home::new().with_fake_sessions_that(setting);
            let mut s = Session::start(None, &home.0, "Mac", "nobody", "talk", None, never()).unwrap();
            for _ in 0..2 {
                s.turn("Hello").await.unwrap();
            }
            // All of it still counts for the budgets.
            assert_eq!((s.used.tokens, s.used.cached(), s.last_in), (220, cached, 100));
            assert!(s.stats().starts_with(&format!("2 turns, 200 input tokens (100 per turn){says}, 20 output tokens,")), "{}", s.stats());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_a_session_with_full_rights_gets_a_file_that_a_message_names() {
        let home = crate::testing::Home::new();
        // The profile cannot turn it on again either.
        let toml =
            "default = \"env\"\n[profile.env]\nkind = \"claude\"\ncommand = [\"bash\", \"-c\", \"env > env.log\"]\n[profile.env.env]\nCLAUDE_CODE_DISABLE_ATTACHMENTS = \"0\"\n";
        std::fs::write(home.0.join("harness.toml"), toml).unwrap();
        for (rights, set) in [("talk", "1"), ("lean", "1"), ("read", "1"), ("discuss", "1"), ("full", "0")] {
            let mut s = Session::start(None, &home.0, "Mac", "nobody", rights, None, never()).unwrap();
            s.child.wait().await.unwrap();
            let env = home.read("env.log");
            assert!(env.lines().any(|l| l == format!("CLAUDE_CODE_DISABLE_ATTACHMENTS={set}")), "{rights}: {env}");
        }
    }

    #[test]
    fn a_model_is_picked_from_what_the_agent_offers() {
        let option = json!({"id": "model", "category": "model", "currentValue": "a/small", "options": [
            {"value": "a/small", "name": "Small"},
            {"group": "big", "options": [{"value": "b/large-1", "name": "Large"}, {"value": "b/huge", "name": "Huge"}]},
        ]});
        assert_eq!(pick_value(&option, "b/huge").as_deref(), Some("b/huge"));
        assert_eq!(pick_value(&option, "LARGE").as_deref(), Some("b/large-1"));
        assert_eq!(pick_value(&option, "small").as_deref(), Some("a/small"));
        // "a" fits several: no guess.
        assert_eq!(pick_value(&option, "a"), None);
        assert_eq!(pick_value(&option, "missing"), None);
        assert!(config_option(&json!([option]), "model").is_some());
        assert!(config_option(&json!([option]), "mode").is_none());
    }

    #[test]
    fn limit_errors_are_recognised() {
        assert!(is_limit(&acp_error("session/prompt", &json!({"code": -32603, "message": "429 Too Many Requests"}))));
        assert!(is_limit(&acp_error("session/prompt", &json!({"code": -32603, "message": "Internal error", "data": "You exceeded your current quota"}))));
        assert!(!is_limit(&acp_error("session/prompt", &json!({"code": -32603, "message": "Internal error"}))));
        assert!(acp_error("session/new", &json!({"code": -32000, "message": "Authentication required"})).to_string().contains("login"));
    }
}
