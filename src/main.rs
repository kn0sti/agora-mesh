//! `agora` — command and daemon of agora-mesh. See ARCHITECTURE.md.

mod control;
mod daemon;
mod demo;
mod harness;
#[cfg(windows)]
mod job;
mod members;
mod memory;
mod project;
mod proto;
mod room;
mod session;
mod state;
#[cfg(test)]
mod testing;
mod text;

use std::collections::HashMap;
use std::io::Write;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};

use control::{Connection, DaemonInfo};
use state::State;

/// Prints a line. A reader that stops early (`agora status | grep -q ...`) is not an error.
macro_rules! say {
    ($($arg:tt)*) => {{
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

#[derive(Parser)]
#[command(name = "agora", version, about = "Symmetric peer-to-peer mesh for Claude Code")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create this machine's identity
    Setup {
        /// Name other peers see, for example "MacBook"
        #[arg(long)]
        name: String,
    },
    /// See a whole room on this machine: no account, no tokens, nothing left behind
    Demo {
        /// Do not pause between the steps
        #[arg(long)]
        fast: bool,
        /// Keep the temporary folder to look at it afterwards
        #[arg(long)]
        keep: bool,
    },
    /// Run the daemon in the foreground
    Daemon,
    /// Show identity, networks, peers and join requests
    Status,
    /// Open a new network and print its network ID
    Open,
    /// Ask to join a network
    Join { network_id: String },
    /// Approve a join request after comparing the words on both screens
    Approve {
        name: String,
        /// The words you compared; the request is approved only if they are its words
        #[arg(long, default_value = "")]
        words: String,
        /// Knowledge level 1, 2 or 3
        #[arg(long, default_value = "1")]
        level: String,
        /// full, read or talk; default: full, or less if it had less when it was a member here before
        #[arg(long, default_value = "")]
        rights: String,
    },
    /// Reject a join request
    Reject { name: String },
    /// Remove a peer from its network
    Revoke { name: String },
    /// Set what a peer may do on this machine
    Trust {
        name: String,
        /// 1, 2 or 3; from 2 on, this peer's invitations are accepted automatically. Unchanged if not given
        #[arg(long, default_value = "")]
        level: String,
        /// full, read or talk: what this peer's sessions may do here. Unchanged if not given
        #[arg(long, default_value = "")]
        rights: String,
        /// ask or auto: with ask, a task of this peer, and a package from a room it opened, waits for `agora go` here, and everything else it asks for only reads
        #[arg(long, default_value = "")]
        work: String,
    },
    /// Open a room, let the agents discuss, and print their result
    Discuss {
        topic: String,
        /// Peer names, comma-separated; default: every peer that is online
        #[arg(long, default_value = "")]
        with: String,
        /// Turns per peer after the briefing
        #[arg(long, default_value = "6")]
        turns: String,
        /// Token budget of the whole room, all peers together
        #[arg(long, default_value = "5000000")]
        tokens: String,
        /// Git repository the room is about; default: the one you are in. "none" for no project
        #[arg(long, default_value = "")]
        project: String,
        /// Importance of the result in the shared memory: high, normal, low or none
        #[arg(long, default_value = "normal")]
        remember: String,
        /// Discuss without tools to save tokens; a second session with tools does the work
        #[arg(long)]
        lean: bool,
        /// Model for every session of the room, for example fable; default: each machine's own
        #[arg(long, default_value = "")]
        model: String,
        /// Harness profile for this machine's session; default: see `agora harness list`
        #[arg(long, default_value = "")]
        harness: String,
        /// Wait for your go once the peers agreed on a split, before anyone starts working
        #[arg(long)]
        approve: bool,
        /// Minutes one work package may take
        #[arg(long, default_value = "60")]
        work_minutes: String,
        /// Tokens of the work phase after which no further package is started; 0 for no cap
        #[arg(long, default_value = "0")]
        work_tokens: String,
    },
    /// Invite another peer into a running room you opened
    Invite { room: String, name: String },
    /// Ask one peer a single question; no session runs on this machine
    Ask {
        question: String,
        /// Peer name; default: the only peer that is online
        #[arg(long, default_value = "")]
        with: String,
        /// Model the peer's session should use; default: its own
        #[arg(long, default_value = "")]
        model: String,
        /// Git repository the question is about; default: the one you are in. "none" for no project
        #[arg(long, default_value = "")]
        project: String,
    },
    /// Hand a task to one peer to carry out; no session runs on this machine
    Delegate {
        task: String,
        /// Peer name; default: the only peer that is online
        #[arg(long, default_value = "")]
        with: String,
        /// Model the peer's session should use; default: its own
        #[arg(long, default_value = "")]
        model: String,
        /// Git repository the task is about; default: the one you are in. "none" for no project
        #[arg(long, default_value = "")]
        project: String,
    },
    /// All peers at a glance: reachable, busy, and how much of their usage limit is used
    Peers,
    /// Let a peer review your changes against a base branch (tracked files, committed or not)
    Review {
        #[arg(long, default_value = "")]
        with: String,
        /// What to diff against; default: the remote's default branch
        #[arg(long, default_value = "")]
        base: String,
        /// Git repository the peer looks things up in; default: the one you are in. "none" for no project: it sees the diff only
        #[arg(long, default_value = "")]
        project: String,
    },
    /// Run a shell command for every event, for example to message your phone; "off" stops it
    Notify { command: String },
    /// Save a fact in the shared memory of all peers
    Remember {
        text: String,
        /// Short title; an entry with the same title is replaced
        #[arg(long, default_value = "")]
        title: String,
        /// high: running sessions are told at once; normal: in the index; low: archive only
        #[arg(long, default_value = "normal")]
        importance: String,
        #[arg(long, default_value = "")]
        network: String,
    },
    /// List the shared memory, or show or forget one entry
    Memory {
        #[command(subcommand)]
        action: Option<MemoryCmd>,
    },
    /// Remove an entry from the shared memory on all peers
    Forget { id: String },
    /// Terms that must never leave this machine: not into the shared memory, and not to a peer
    Block {
        #[command(subcommand)]
        action: BlockCmd,
    },
    /// Mirror the shared memory into an Obsidian vault folder, or "off"
    Obsidian { path: String },
    /// Print what happened: join requests, changes to the members, invitations, work that waits for you, paused and closed rooms, important memory entries
    Events {
        /// Keep running and print new events as they happen
        #[arg(long)]
        follow: bool,
    },
    /// Local clones a room session may work in
    Project {
        #[command(subcommand)]
        action: ProjectCmd,
    },
    /// Token use of the rooms this machine took part in
    Stats,
    /// Measure the fixed context of a session on this machine (uses real sessions)
    Bench {
        /// Harness profile to measure; default: this machine's
        #[arg(long)]
        harness: Option<String>,
    },
    /// The programs and model services this machine's sessions can run on
    Harness {
        #[command(subcommand)]
        action: Option<HarnessCmd>,
    },
    /// Wait for the result of a room that paused for a human
    Wait { room: String },
    /// List running rooms and open invitations, or show all of one that waits for you
    Rooms { room: Option<String> },
    /// Accept a room invitation
    Accept { room: String },
    /// Decline a room invitation
    Decline { room: String },
    /// Say something in a running room as a human
    Say {
        room: String,
        text: String,
        /// Grant every peer this many more turns
        #[arg(long, default_value = "0")]
        turns: String,
    },
    /// Let the work start: the split a room you opened agreed on, or the package or task that waits on this machine
    Go {
        room: String,
        /// The code that `agora rooms <room>`, `agora discuss` and `agora wait` show with what waits; without it you are shown that, and nothing starts
        code: Option<String>,
    },
    /// End a room that waits for you without the work, or refuse the package or task that waits on this machine
    Cancel { room: String },
    /// Follow a room's log
    Watch { room: String },
    /// Stop all rooms and their sessions on this machine; a room you opened here stops on the other machines too
    Panic,
    /// Stop the daemon
    Stop,
}

#[derive(Subcommand)]
enum MemoryCmd {
    /// List all entries
    List,
    /// Print one entry
    Show { id: String },
    /// Remove an entry on all peers
    Forget { id: String },
}

#[derive(Subcommand)]
enum BlockCmd {
    Add { term: String },
    List,
    Remove { term: String },
}

#[derive(Subcommand)]
enum HarnessCmd {
    /// List this machine's profiles
    List,
    /// List the presets `add` knows
    Presets,
    /// Add a profile from a preset, for example `agora harness add deepseek --key env:DEEPSEEK_API_KEY`
    Add {
        preset: String,
        /// Name of the profile; default: the preset's name
        #[arg(long)]
        name: Option<String>,
        /// Where the key comes from: env:NAME, file:PATH or "cmd:COMMAND". For an agent: VARIABLE=SOURCE
        #[arg(long)]
        key: Option<String>,
        /// Address of the model service, where the preset has none
        #[arg(long)]
        url: Option<String>,
        /// Model to use instead of the preset's
        #[arg(long)]
        model: Option<String>,
        /// Model for small background tasks; default: the preset's, or --model
        #[arg(long)]
        small_model: Option<String>,
        /// For the preset `acp`: the agent's command, for example "opencode acp"
        #[arg(long)]
        command: Option<String>,
        /// Claude Code's permission mode for sessions that may work; default: auto
        #[arg(long)]
        permission_mode: Option<String>,
        /// The agent's model runs on this machine, so the profile is not external
        #[arg(long)]
        local: bool,
    },
    /// Remove a profile
    Remove { name: String },
    /// Make a profile the one this machine's sessions use
    Default { name: String },
    /// Run two turns on a profile and report what works (uses a real session)
    Test { name: Option<String> },
}

#[derive(Subcommand)]
enum ProjectCmd {
    /// Register a clone; default: the repository you are in
    Add { path: Option<String> },
    /// List registered clones
    List,
    /// Forget a registered clone
    Remove { path: String },
}

fn cwd() -> String {
    std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

fn main() -> Result<()> {
    // `agora demo` starts this binary in place of `claude`.
    if demo::is_agent() {
        return demo::agent();
    }
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Demo { fast, keep } => demo::run(fast, keep),
        Cmd::Setup { name } => setup(&name),
        Cmd::Daemon => {
            #[cfg(unix)]
            leave_session()?;
            tokio::runtime::Runtime::new()?.block_on(daemon::run())
        }
        Cmd::Stop => stop(),
        Cmd::Status => call("status", &[]),
        Cmd::Open => call("open", &[]),
        Cmd::Join { network_id } => call("join", &[("ticket", network_id)]),
        Cmd::Approve { name, words, level, rights } => call("approve", &[("name", name), ("words", words), ("level", level), ("rights", rights)]),
        Cmd::Reject { name } => call("reject", &[("name", name)]),
        Cmd::Revoke { name } => call("revoke", &[("name", name)]),
        Cmd::Discuss { topic, with, turns, tokens, project, remember, lean, model, harness, approve, work_minutes, work_tokens } => call(
            "discuss",
            &[
                ("topic", topic),
                ("with", with),
                ("turns", turns),
                ("tokens", tokens),
                ("project", project),
                ("remember", remember),
                ("lean", if lean { "1".into() } else { String::new() }),
                ("model", model),
                ("harness", harness),
                ("approve", if approve { "1".into() } else { String::new() }),
                ("work_minutes", work_minutes),
                ("work_tokens", work_tokens),
                ("cwd", cwd()),
            ],
        ),
        Cmd::Invite { room, name } => call("invite", &[("room", room), ("name", name)]),
        Cmd::Ask { question, with, model, project } => call("ask", &[("question", question), ("with", with), ("model", model), ("project", project), ("cwd", cwd())]),
        Cmd::Delegate { task, with, model, project } => call("delegate", &[("question", task), ("with", with), ("model", model), ("project", project), ("cwd", cwd())]),
        Cmd::Peers => call("peers", &[]),
        Cmd::Review { with, base, project } => review(with, base, project),
        Cmd::Notify { command } => call("notify", &[("command", command)]),
        Cmd::Remember { text, title, importance, network } => call("remember", &[("text", text), ("title", title), ("importance", importance), ("network", network)]),
        Cmd::Memory { action } => match action.unwrap_or(MemoryCmd::List) {
            MemoryCmd::List => call("memory", &[("action", "list".into())]),
            MemoryCmd::Show { id } => call("memory", &[("action", "show".into()), ("id", id)]),
            MemoryCmd::Forget { id } => call("memory", &[("action", "forget".into()), ("id", id)]),
        },
        Cmd::Forget { id } => call("memory", &[("action", "forget".into()), ("id", id)]),
        Cmd::Block { action } => match action {
            BlockCmd::Add { term } => call("block", &[("action", "add".into()), ("term", term)]),
            BlockCmd::List => call("block", &[("action", "list".into())]),
            BlockCmd::Remove { term } => call("block", &[("action", "remove".into()), ("term", term)]),
        },
        Cmd::Obsidian { path } => call("obsidian", &[("path", path)]),
        Cmd::Events { follow } => events(follow),
        Cmd::Project { action } => match action {
            ProjectCmd::Add { path } => call("project", &[("action", "add".into()), ("path", path.unwrap_or_else(cwd))]),
            ProjectCmd::List => call("project", &[("action", "list".into())]),
            ProjectCmd::Remove { path } => call("project", &[("action", "remove".into()), ("path", path)]),
        },
        Cmd::Stats => stats(),
        Cmd::Bench { harness } => {
            say!("Measuring with real sessions; this takes about a minute.");
            say!("{}", tokio::runtime::Runtime::new()?.block_on(session::bench(harness.as_deref()))?);
            Ok(())
        }
        Cmd::Harness { action } => harness_cmd(action.unwrap_or(HarnessCmd::List)),
        Cmd::Wait { room } => call("wait", &[("room", room)]),
        Cmd::Trust { name, level, rights, work } => call("trust", &[("name", name), ("level", level), ("rights", rights), ("work", work)]),
        Cmd::Go { room, code } => call("go", &[("room", room), ("code", code.unwrap_or_default())]),
        Cmd::Cancel { room } => call("cancel", &[("room", room)]),
        Cmd::Rooms { room } => call("rooms", &[("room", room.unwrap_or_default())]),
        Cmd::Accept { room } => call("accept", &[("room", room)]),
        Cmd::Decline { room } => call("decline", &[("room", room)]),
        Cmd::Say { room, text, turns } => call("say", &[("room", room), ("text", text), ("turns", turns)]),
        Cmd::Panic => call("panic", &[]),
        Cmd::Watch { room } => watch(&room),
    }
}

fn harness_cmd(action: HarnessCmd) -> Result<()> {
    match action {
        HarnessCmd::List => say!("{}", harness::list()?),
        HarnessCmd::Presets => say!("{}", harness::presets()),
        HarnessCmd::Add { preset, name, key, url, model, small_model, command, permission_mode, local } => {
            let found = harness::PRESETS.iter().find(|p| p.name == preset).ok_or_else(|| anyhow!("no preset named \"{preset}\"; see `agora harness presets`"))?;
            let (name, profile, notes) = harness::build(found, &harness::AddOptions { name, key, url, model, small_model, command, permission_mode, local })?;
            harness::add(&name, profile)?;
            say!("Added the harness profile \"{name}\" to {}.", harness::path().display());
            for note in notes {
                say!("{note}");
            }
            say!("Try it with `agora harness test {name}`; make it this machine's with `agora harness default {name}`.");
        }
        HarnessCmd::Remove { name } => {
            harness::remove(&name)?;
            say!("Removed the harness profile \"{name}\".");
        }
        HarnessCmd::Default { name } => {
            harness::set_default(&name)?;
            say!("Sessions on this machine now run on \"{name}\". Rooms that are already running keep theirs.");
        }
        HarnessCmd::Test { name } => {
            say!("Running two turns with a real session.");
            say!("{}", tokio::runtime::Runtime::new()?.block_on(session::try_out(name.as_deref()))?);
        }
    }
    Ok(())
}

fn setup(name: &str) -> Result<()> {
    if let Some(existing) = State::load()? {
        bail!("already set up as \"{}\" in {}", existing.name, state::home().display());
    }
    if name.trim().is_empty() || name.len() > 32 || name.chars().any(|c| c.is_control() || c.is_whitespace()) {
        bail!("the name must be 1 to 32 characters without spaces");
    }
    let key: [u8; 32] = rand::random();
    let public = iroh::SecretKey::from_bytes(&key).public();
    State { name: name.to_string(), secret_key: data_encoding::HEXLOWER.encode(&key), ..State::default() }.save()?;
    say!("Set up peer \"{name}\" with id {public}");
    say!("Data directory: {}", state::home().display());
    Ok(())
}

fn connect() -> Result<Option<Connection>> {
    DaemonInfo::read().map_or(Ok(None), |info| Connection::open(&info))
}

/// Connects to the daemon and starts it first if it is not running.
fn connect_or_start() -> Result<Connection> {
    if let Some(c) = connect()? {
        return Ok(c);
    }
    if State::load()?.is_none() {
        bail!("not set up yet: run `agora setup --name <peer-name>` first");
    }
    let mut daemon = start_daemon()?;
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(c) = connect()? {
            return Ok(c);
        }
        // It ends without an error if another daemon runs, and that one can have been stopped just now.
        if daemon.try_wait()?.is_some_and(|status| status.success()) {
            daemon = start_daemon()?;
        }
    }
    bail!("the daemon did not start; see {}", state::home().join("daemon.log").display())
}

fn start_daemon() -> Result<std::process::Child> {
    let log = state::append_private(&state::home().join("daemon.log"))?;
    keep_std_handles_from_children();
    let mut daemon = std::process::Command::new(std::env::current_exe()?);
    daemon.arg("daemon").stdin(std::process::Stdio::null()).stdout(log.try_clone()?).stderr(log);
    // If a session called this command, the daemon must not end with what else came from that session; see `session::end`.
    daemon.env_remove(session::SESSION_ID);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut daemon, 0);
    daemon.spawn().context("starting the daemon")
}

/// The same for `agora daemon` that a session called itself. The system goes on showing the
/// environment a program was started with, whatever it removes, so the daemon starts once more.
#[cfg(unix)]
fn leave_session() -> Result<()> {
    use std::os::unix::process::CommandExt;
    if std::env::var_os(session::SESSION_ID).is_none() {
        return Ok(());
    }
    unsafe extern "C" {
        fn setpgid(pid: i32, group: i32) -> i32;
    }
    // Out of the group of a script that goes on. It fails for one that `setsid` started, which has a group of its own.
    let _ = unsafe { setpgid(0, 0) };
    let mut again = std::process::Command::new(std::env::current_exe()?);
    Err(again.args(std::env::args_os().skip(1)).env_remove(session::SESSION_ID).exec()).context("starting the daemon without the ID of a session")
}

/// On Windows a child inherits every inheritable handle, so the daemon would
/// keep this command's stdout open: `agora status | findstr x` would never end,
/// because the pipe stays open as long as the daemon runs.
#[cfg(windows)]
fn keep_std_handles_from_children() {
    use std::os::windows::io::AsRawHandle;
    unsafe extern "system" {
        fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    for handle in [std::io::stdin().as_raw_handle(), std::io::stdout().as_raw_handle(), std::io::stderr().as_raw_handle()] {
        if !handle.is_null() {
            // A handle that cannot be changed (a console, for example) holds no pipe open.
            let _ = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

#[cfg(not(windows))]
fn keep_std_handles_from_children() {}

fn call(cmd: &str, args: &[(&str, String)]) -> Result<()> {
    let daemon = connect_or_start()?;
    if let Some(info) = DaemonInfo::read().filter(DaemonInfo::outdated) {
        eprintln!(
            "The running daemon is older than this command ({}), and its rules hold until it ends: `agora stop` ends it, the next command starts the new one.",
            control::VERSION
        );
        // One before 0.6.2 approves whatever the words are.
        if !info.proves && cmd == "approve" && args.iter().any(|(k, v)| *k == "words" && !v.trim().is_empty()) {
            bail!("not approved: this daemon does not check the words. Run `agora stop`, then this command again");
        }
    }
    let resp = daemon.request(cmd, args.iter().map(|(k, v)| (k.to_string(), v.clone())).collect())?;
    // Much of what the daemon answers was written on another machine.
    let text = text::clean(&resp.text);
    if resp.ok {
        say!("{}", text.trim_end());
        Ok(())
    } else {
        bail!("{text}")
    }
}

/// Sends the difference between the working tree and a base branch to a peer
/// and prints its findings.
fn review(with: String, base: String, project: String) -> Result<()> {
    let git = |args: &[&str]| -> Option<String> {
        let out = std::process::Command::new("git").args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let base = if base.is_empty() {
        git(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "main".into())
    } else {
        base
    };
    let mut diff = git(&["diff", &base]).ok_or_else(|| anyhow!("could not diff against {base}; run this inside a git repository"))?;
    if diff.trim().is_empty() {
        bail!("nothing to review: no difference to {base}");
    }
    const MAX: usize = 150_000;
    let mut note = String::new();
    if diff.len() > MAX {
        let mut cut = MAX;
        while !diff.is_char_boundary(cut) {
            cut -= 1;
        }
        diff.truncate(cut);
        note = format!("\nThe diff was cut off after {MAX} bytes; say that your review covers only the part you saw.");
    }
    let context = if project == "none" {
        "You have no clone of the project; judge what the diff shows, and say what you would have to look up."
    } else {
        "You have your own clone of the project for context, but the change is not applied there; judge what the diff shows."
    };
    let question = format!(
        "Review this change (diff against {base}). {context} Report findings ordered by severity, one per line as `file:line - problem - suggestion`. \
Report only what you are confident is wrong or risky, and say plainly if you find nothing.{note}\n\n```diff\n{diff}\n```"
    );
    call("ask", &[("question", question), ("with", with), ("project", project), ("cwd", cwd())])
}

/// Prints events.log: the last 20 lines, or with `follow` every new line as it
/// is written. The plugin's monitor runs this to tell a session what happened.
fn events(follow: bool) -> Result<()> {
    let path = state::home().join("events.log");
    let show = |line: &str| {
        let mut parts = line.splitn(3, '\t');
        if let (Some(_), Some(kind), Some(text)) = (parts.next(), parts.next(), parts.next()) {
            say!("[agora] {kind}: {}", text::clean(text));
        }
    };
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    if !follow {
        let lines: Vec<&str> = text.lines().collect();
        if lines.is_empty() {
            say!("no events yet");
        }
        lines[lines.len().saturating_sub(20)..].iter().for_each(|l| show(l));
        return Ok(());
    }
    let mut shown = text.len();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if text.len() > shown {
            text[shown..].lines().for_each(show);
            shown = text.len();
        }
    }
}

/// Prints what the rooms on this machine cost, oldest first.
fn stats() -> Result<()> {
    let mut rows: Vec<serde_json::Value> = Vec::new();
    if let Ok(dirs) = std::fs::read_dir(state::home().join("rooms")) {
        for d in dirs.flatten() {
            if let Ok(text) = std::fs::read_to_string(d.path().join("stats.json"))
                && let Ok(v) = serde_json::from_str(&text)
            {
                rows.push(v);
            }
        }
    }
    if rows.is_empty() {
        say!("no closed rooms on this machine");
        return Ok(());
    }
    rows.sort_by_key(|v| v["closed_at"].as_u64().unwrap_or(0));
    say!("{:<9} {:<8} {:>4} {:>5} {:>9} {:>8} {:>8} {:>10} {:>5}  {}", "room", "role", "msgs", "turns", "in/turn", "cached", "out", "all peers", "secs", "closed because");
    let (mut sum_in, mut sum_out) = (session::Used::default(), 0u64);
    for v in &rows {
        let n = |k: &str| v[k].as_u64().unwrap_or(0);
        let per_turn = |tokens: u64| tokens.checked_div(n("turns")).unwrap_or(0);
        // Rooms from before 0.8.0 do not have it, and not every harness reports it.
        let read = session::Used::new(n("tokens_in"), v["tokens_cached"].as_u64());
        let all = v["all_peers_tokens"].as_u64().map(|x| x.to_string()).unwrap_or_else(|| "-".into());
        say!(
            "{:<9} {:<8} {:>4} {:>5} {:>9} {:>8} {:>8} {:>10} {:>5}  {}",
            v["room"].as_str().unwrap_or("?"),
            v["role"].as_str().unwrap_or("?"),
            n("messages"),
            n("turns"),
            per_turn(read.tokens),
            read.cached().map_or("-".into(), |c| per_turn(c).to_string()),
            n("tokens_out"),
            all,
            n("duration_s"),
            text::one_line(v["reason"].as_str().unwrap_or("?"), 80)
        );
        sum_in = sum_in + read;
        sum_out += n("tokens_out");
    }
    say!("\nThis machine's sessions in {} room(s): {} input tokens{}, {sum_out} output tokens.", rows.len(), sum_in.tokens, sum_in.cache_note());
    say!("\"in/turn\" is the context a session reads on every turn, \"cached\" the part of it that came from the cache; \"all peers\" is known only for rooms opened here.");
    Ok(())
}

/// Prints a room's log as it grows, until the room has a result.
fn watch(room: &str) -> Result<()> {
    let dir = room::room_dir(room);
    let log = dir.join("log.md");
    if !log.exists() {
        bail!("no room {room} on this machine");
    }
    let mut shown = 0;
    loop {
        let done = dir.join("result.md").exists();
        let text = std::fs::read_to_string(&log)?;
        if text.len() > shown {
            print!("{}", text::clean(&text[shown..]));
            std::io::stdout().flush()?;
            shown = text.len();
        }
        if done {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Asks the daemon to stop and waits until it has. The request goes through
/// the control socket, so it can only reach the daemon that owns this data
/// directory, never another process that happens to have its old pid.
fn stop() -> Result<()> {
    let Some(daemon) = connect()? else {
        say!("The daemon is not running.");
        return Ok(());
    };
    let port = daemon.port;
    let _ = daemon.request("shutdown", HashMap::new());
    // It takes leave of its rooms first.
    for _ in 0..100 {
        if TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(200)).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    say!("Stopped the daemon.");
    Ok(())
}
