//! Which local directory belongs to a room's project.
//!
//! A room names its project by the git remote URL. Each machine keeps a list of
//! local clones and starts the room session in the one whose `origin` matches.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::text;

/// How long git may take for what the daemon wants to know. Origin may not
/// answer, and neither may the drive a clone is on.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(20);

/// What somebody who looked for something can say about it.
#[derive(Debug, Clone, PartialEq)]
pub enum Found<T> {
    There(T),
    /// It was looked for, and it is not there.
    Missing,
    /// Nobody could look: git did not answer in time, or could not read what it
    /// was asked about. Whoever is told must not take that for `Missing`.
    Unknown,
}

/// How git, or another program, ended.
pub enum Answer {
    /// It succeeded, with this output.
    Yes(Vec<u8>),
    /// It did not, with this exit code; without one it could not be started, or was killed.
    No(Option<i32>),
    /// It had not ended when the time was up.
    Late,
}

/// Runs git until `until` at most. It never asks for a password.
fn ask(dir: &Path, args: &[&str], until: Instant) -> Answer {
    let mut git = Command::new("git");
    git.arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0");
    output(git, until)
}

/// Runs any program until `until` at most.
pub fn output(mut program: Command, until: Instant) -> Answer {
    let left = || until.checked_duration_since(Instant::now());
    if left().is_none() {
        return Answer::Late;
    }
    let Ok(mut child) = program.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return Answer::No(None) };
    let mut stdout = child.stdout.take().expect("it is piped");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = vec![];
        stdout.read_to_end(&mut out).map(|_| tx.send(out))
    });
    let out = left().and_then(|left| rx.recv_timeout(left).ok());
    while out.is_some() && left().is_some() {
        match child.try_wait() {
            Ok(Some(status)) => return out.filter(|_| status.success()).map_or(Answer::No(status.code()), Answer::Yes),
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    // Not waited for here: on a drive that does not answer, even its end can take long.
    std::thread::spawn(move || child.wait());
    Answer::Late
}

/// What git prints, if it succeeds before `until`.
fn git_bytes(dir: &Path, args: &[&str], until: Instant) -> Option<Vec<u8>> {
    if let Answer::Yes(out) = ask(dir, args, until) { Some(out) } else { None }
}

fn git(dir: &Path, args: &[&str], until: Instant) -> Option<String> {
    let out = git_bytes(dir, args, until)?;
    Some(String::from_utf8_lossy(&out).trim().to_string()).filter(|s| !s.is_empty())
}

/// The repository `start` lies in: normalized origin URL and top-level directory.
/// Missing if there is none, or it has no origin.
pub fn locate(start: &Path) -> Found<(String, PathBuf)> {
    locate_until(start, Instant::now() + GIT_TIMEOUT)
}

fn locate_until(start: &Path, until: Instant) -> Found<(String, PathBuf)> {
    let line = |out: &[u8]| String::from_utf8_lossy(out).trim().to_string();
    // Git ends in the same way where no repository is, where it cannot read the one that is there, and
    // where that has no files at this place: within `.git`, or beside a bare one that holds the worktrees.
    let no_files = || matches!(ask(start, &["rev-parse", "--is-inside-work-tree"], until), Answer::Yes(_));
    let top = match ask(start, &["rev-parse", "--show-toplevel"], until) {
        Answer::Yes(out) => line(&out),
        Answer::No(_) if !may_be_in_a_repository(start) || no_files() => return Found::Missing,
        Answer::No(_) | Answer::Late => return Found::Unknown,
    };
    match ask(Path::new(&top), &["remote", "get-url", "origin"], until) {
        Answer::Yes(url) if !line(&url).is_empty() => Found::There((normalize(&line(&url)), PathBuf::from(top))),
        Answer::Yes(_) | Answer::No(_) => Found::Missing,
        Answer::Late => Found::Unknown,
    }
}

/// Whether `dir`, or a directory above it, has a `.git`, or cannot be looked at.
fn may_be_in_a_repository(dir: &Path) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    let may_be = |path: &Path| path.symlink_metadata().map_or_else(|e| !matches!(e.kind(), NotFound | NotADirectory), |_| true);
    may_be(dir) && dir.ancestors().any(|d| may_be(&d.join(".git")))
}

/// Reduces the usual spellings of a remote URL to `host/owner/repo`, so that
/// `git@github.com:Owner/Repo.git` and `https://github.com/owner/repo` match.
/// A path on this machine keeps its capital letters: sessions are told it.
pub fn normalize(url: &str) -> String {
    let url = url.trim();
    let mut s = if url.starts_with('/') { url.to_string() } else { url.to_lowercase() };
    let mut had_scheme = false;
    for scheme in ["ssh://", "https://", "http://", "git://"] {
        if let Some(rest) = s.strip_prefix(scheme) {
            s = rest.to_string();
            had_scheme = true;
            break;
        }
    }
    // Drop `user@` in front of the host.
    if let Some(at) = s.find('@')
        && !s[..at].contains('/')
    {
        s = s[at + 1..].to_string();
    }
    // scp-like `host:owner/repo`
    if !had_scheme
        && let Some(colon) = s.find(':')
        && !s[..colon].contains('/')
    {
        s.replace_range(colon..colon + 1, "/");
    }
    let s = s.trim_end_matches('/');
    s.strip_suffix(".git").unwrap_or(s).to_string()
}

/// The registered local clone of `url`, if this machine has one. Unknown if
/// there is none among those that git could read, and it could not read all.
pub fn resolve(projects: &[String], url: &str) -> Found<PathBuf> {
    let wanted = normalize(url).to_lowercase();
    let mut otherwise = Found::Missing;
    for dir in projects.iter().map(PathBuf::from) {
        match locate(&dir) {
            Found::There((u, _)) if u.to_lowercase() == wanted => return Found::There(dir),
            Found::There(_) | Found::Missing => {}
            Found::Unknown => otherwise = Found::Unknown,
        }
    }
    otherwise
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn spellings_of_one_remote_match() {
        let want = "github.com/owner/repo";
        for url in [
            "git@github.com:Owner/Repo.git",
            "https://github.com/owner/repo",
            "https://github.com/owner/repo.git/",
            "ssh://git@github.com/owner/repo.git",
            "https://user@github.com/owner/repo",
            "  git://github.com/owner/repo.git\n",
        ] {
            assert_eq!(normalize(url), want, "{url}");
        }
        assert_ne!(normalize("git@github.com:owner/other.git"), want);
        assert_eq!(normalize("/Users/Me/Shop.git/"), "/Users/Me/Shop");
    }
}

/// The branch of a work package, `agora/<room>/<peer>`. The daemon runs git with
/// it on its own, and the name can come from another machine, so there is no
/// other way to get one than the two functions below, and the functions that
/// run git take nothing else.
#[derive(Debug, Clone, PartialEq)]
pub struct Branch(String);

fn branch_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.')
}

impl Branch {
    /// The branch of a peer's packages in a room.
    pub fn of(room: &str, peer: &str) -> Branch {
        let mut name: String = peer.to_lowercase().chars().filter(|c| branch_char(*c)).collect();
        // What git does not take as the end of a branch's name.
        while name.contains("..") {
            name = name.replace("..", ".");
        }
        while let Some(shorter) = name.strip_suffix(".lock").or(name.strip_suffix('.')).or(name.strip_prefix('.')) {
            name = shorter.to_string();
        }
        Branch(format!("agora/{room}/{}", if name.is_empty() { "peer" } else { &name }))
    }

    /// A branch another machine named, if it is one of this room's.
    pub fn parse(room: &str, branch: &str) -> Option<Branch> {
        let name = branch.strip_prefix("agora/")?.strip_prefix(room)?.strip_prefix('/')?;
        let fits = (1..=64).contains(&name.chars().count()) && name.chars().all(branch_char);
        let git_takes_it = !name.contains("..") && !name.starts_with('.') && !name.ends_with('.') && !name.ends_with(".lock");
        (fits && git_takes_it).then(|| Branch(branch.to_string()))
    }

    /// The branch in this clone, as a full name: git reads it as nothing else.
    fn local(&self) -> String {
        format!("refs/heads/{}", self.0)
    }

    /// What this clone knows of the branch on origin.
    fn remote(&self) -> String {
        format!("refs/remotes/origin/{}", self.0)
    }
}

impl std::fmt::Display for Branch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What git says about a package's branch in a clone, so that a report on a
/// package need not be taken on trust.
pub struct BranchFacts {
    /// Short hash and subject of the branch's last commit; missing if the branch does not exist here.
    pub head: Found<String>,
    /// Whether the branch is on origin with the same commit, as far as this clone knows.
    /// None if git could not say.
    pub pushed: Option<bool>,
    /// Changed files that are not committed; none if git could not say.
    pub uncommitted: Option<Vec<String>>,
    /// The last commits of the branch, newest first.
    pub commits: Vec<String>,
}

/// The commit of origin's main branch, if this clone knows which one that is.
fn main_tip(dir: &Path, until: Instant) -> Option<String> {
    git(dir, &["rev-parse", "--verify", "--quiet", "refs/remotes/origin/HEAD"], until)
}

/// The last commits of a branch, newest first: short hash and subject. Those
/// of the main branch are left out, unless the branch has no others.
fn last_commits(dir: &Path, name: &str, until: Instant) -> Vec<String> {
    let log = |count: &str, without: &str| git(dir, &["log", "--no-show-signature", count, "--format=%h \"%s\"", name, without, "--"], until);
    let own = main_tip(dir, until).and_then(|main| log("-4", &format!("^{main}")).or_else(|| log("-1", name)));
    let out = own.or_else(|| log("-4", name)).unwrap_or_default();
    // A subject can hold a character that ends a line. What is said about the branch has to stay on one.
    out.lines().map(|l| text::one_line(l, 2000)).collect()
}

/// The commit a reference of this clone is at.
fn tip(dir: &Path, name: &str, until: Instant) -> Found<String> {
    match ask(dir, &["rev-parse", "--verify", "--quiet", name], until) {
        Answer::Yes(out) => Found::There(String::from_utf8_lossy(&out).trim().to_string()),
        // It says so too of a reference it cannot read. The second question tells the two
        // apart, with exit code 1 for that; git before 2.43 does not know it and ends with 129.
        Answer::No(Some(1)) if matches!(ask(dir, &["show-ref", "--exists", name], until), Answer::No(Some(code)) if code != 1) => Found::Missing,
        _ => Found::Unknown,
    }
}

/// Reads the facts. What git did not say before `until` is unknown in them.
pub fn branch_facts(dir: &Path, branch: &Branch, until: Instant) -> BranchFacts {
    let name = branch.local();
    let (local, remote) = (tip(dir, &name, until), tip(dir, &branch.remote(), until));
    let commits = if let Found::There(_) = local { last_commits(dir, &name, until) } else { vec![] };
    let changed = git_bytes(dir, &["status", "--short"], until).map(|out| String::from_utf8_lossy(&out).trim().to_string());
    BranchFacts {
        head: match (&local, commits.first()) {
            (Found::Missing, _) => Found::Missing,
            (_, Some(head)) => Found::There(head.clone()),
            (_, None) => Found::Unknown,
        },
        pushed: match (&local, &remote) {
            (Found::There(here), Found::There(there)) => Some(here == there),
            (_, Found::Missing) | (Found::Missing, _) => Some(false),
            _ => None,
        },
        uncommitted: changed.map(|files| files.lines().take(8).map(|l| l.trim().to_string()).collect()),
        commits,
    }
}

/// How `check_line` says that a machine has commits which origin has not.
const NOT_PUSHED: &str = "and not pushed: it exists on that machine only";

/// How it says that nobody knows whether origin has them.
const PUSH_UNKNOWN: &str = "and git could not say whether that is pushed";

/// Whether a report ends with the line from git, and that says that all
/// commits of the branch are on origin. Without the line nobody knows: the
/// machine withheld the text, or its version adds none to such a report.
pub fn says_pushed(report: &str, branch: &Branch) -> bool {
    report.lines().last().is_some_and(|l| {
        let pushed = l.contains(" and pushed.") || l.contains(" and pushed;");
        l.starts_with("Checked on ") && l.contains(&format!(": `{branch}` is at ")) && pushed && ![NOT_PUSHED, PUSH_UNKNOWN].iter().any(|not| l.contains(not))
    })
}

/// One line for a report on a package.
pub fn check_line(who: &str, branch: &Branch, f: &BranchFacts) -> String {
    let branch_part = match (&f.head, f.pushed) {
        (Found::Missing, _) => format!("there is no branch `{branch}` in its clone, so nothing was committed for this package"),
        (Found::Unknown, _) => format!("git could not read `{branch}` in its clone, so it is not known what was committed for this package"),
        (Found::There(head), Some(true)) => format!("`{branch}` is at {head} and pushed"),
        (Found::There(head), Some(false)) => format!("`{branch}` is at {head} {NOT_PUSHED}"),
        (Found::There(head), None) => format!("`{branch}` is at {head} {PUSH_UNKNOWN}"),
    };
    let rest = match f.uncommitted.as_ref().map(Vec::len) {
        Some(0) => String::new(),
        Some(1) => "; 1 changed file in that clone is not committed".to_string(),
        Some(n) => format!("; {n} changed files in that clone are not committed"),
        None => "; whether changed files in that clone are not committed is not known".to_string(),
    };
    format!("Checked on {who}: {branch_part}{rest}.")
}

/// What the taker of a package is told about the state its first owner left it in.
pub fn handover_note(who: &str, branch: &Branch, f: &BranchFacts) -> String {
    let mut note = check_line(who, branch, f);
    if f.commits.len() > 1 {
        note.push_str(&format!(" Its last commits: {}.", f.commits.join("; ")));
    }
    if let Some(files) = f.uncommitted.as_ref().filter(|files| !files.is_empty()) {
        note.push_str(&format!(" Not committed, and so not available to anyone else: {}.", files.join(", ")));
    }
    note
}

/// Fetches one branch from origin. Returns whether origin has the branch and
/// gave it before `until`.
fn fetch(dir: &Path, branch: &Branch, until: Instant) -> bool {
    fetch_refs(dir, &branch.local(), &branch.remote(), until)
}

/// Changes the remote-tracking refs `to` and nothing else: no tags, no submodules.
fn fetch_refs(dir: &Path, from: &str, to: &str, until: Instant) -> bool {
    let refspec = format!("+{from}:{to}");
    git_bytes(dir, &["fetch", "-q", "--no-tags", "--no-recurse-submodules", "--", "origin", &refspec], until).is_some()
}

/// Whether origin answers before `until` that it does not have the branch. A
/// fetch ends in the same way then as when origin cannot be reached.
fn origin_lacks(dir: &Path, branch: &Branch, until: Instant) -> bool {
    matches!(ask(dir, &["ls-remote", "--exit-code", "--", "origin", &branch.local()], until), Answer::No(Some(2)))
}

/// The line of a commit message that says what its author meant to do next.
fn next_line(body: &str) -> Option<String> {
    body.lines().rev().find_map(|l| l.trim().strip_prefix("Next:").map(|n| n.trim().to_string())).filter(|n| !n.is_empty())
}

/// What the taker of a package can fetch: the state of its branch on origin,
/// read on the taker's machine, so it does not depend on the peer that stopped.
/// Origin may take as long as `limit`, and so may this clone.
pub fn origin_note(dir: &Path, branch: &Branch, limit: Duration) -> String {
    let until = Instant::now() + limit;
    let fetched = fetch(dir, branch, until);
    if !fetched && origin_lacks(dir, branch, until) {
        return format!("Fetched here: origin has no branch `{branch}`, so there is nothing of this package to go on from. Start it from the plan.");
    }
    let (remote, until) = (branch.remote(), Instant::now() + limit);
    let commits = last_commits(dir, &remote, until).join("; ");
    if !fetched {
        let before = if commits.is_empty() { String::new() } else { format!(" What this clone had of it before ends with these commits: {commits}.") };
        return format!(
            "Not fetched here: git could not get `{branch}` from origin, so it is not known what of this package was pushed.{before} \
Fetch it before you start. If origin says that it has no such branch, start from the plan; if you cannot reach origin either, go on from what is here and say so in your report."
        );
    }
    let next = match git(dir, &["log", "-1", "--format=%b", &remote, "--"], until).as_deref().and_then(next_line) {
        Some(n) => format!(" Its last commit says what was to come next: {n}."),
        None => String::new(),
    };
    let commits = if commits.is_empty() { "; git could not list its commits here.".to_string() } else { format!(" with these last commits: {commits}.") };
    format!("Fetched here: origin has `{branch}`{commits}{next} Go on from that; whatever else the first owner did is not there.")
}

/// The commits a session makes on the branch of its package, to tell of them while it works.
#[derive(Clone)]
pub struct NewCommits {
    dir: PathBuf,
    branch: Branch,
    /// Commits that are not news, with all that came before them.
    known: Vec<String>,
}

impl NewCommits {
    /// What the branch can start from is there already: another peer's work after a handover, or this peer's last package.
    pub fn from_now(dir: &Path, branch: &Branch, until: Instant) -> NewCommits {
        let starts = ["HEAD".to_string(), branch.local(), branch.remote()];
        let known = starts.iter().filter_map(|r| git(dir, &["rev-parse", "--verify", "--quiet", r], until)).collect();
        NewCommits { dir: dir.to_path_buf(), branch: branch.clone(), known }
    }

    /// What came since the last look: how many commits, and the subject of the newest.
    pub fn look(&mut self, until: Instant) -> Option<(usize, String)> {
        let (branch, own_on_origin) = (self.branch.local(), format!("--exclude=*/{}", self.branch));
        let mut args = vec!["log", "--no-show-signature", "--max-count=1000", "--format=%H %s", &branch, "--not"];
        args.extend(self.known.iter().map(String::as_str));
        // What the session takes over from any other branch on origin is not its own.
        args.extend([own_on_origin.as_str(), "--remotes", "--"]);
        let out = git(&self.dir, &args, until)?;
        let newest = out.lines().next()?;
        let (hash, subject) = newest.split_once(' ').unwrap_or((newest, ""));
        self.known.push(hash.to_string());
        Some((out.lines().count(), subject.to_string()))
    }
}

/// A branch of a work phase, as the opener knows it.
#[derive(Clone)]
pub struct Worked {
    pub branch: Branch,
    /// The peers that worked on it, in that order.
    pub peers: Vec<String>,
    /// By the last report on it, all its commits are on origin.
    pub pushed: bool,
}

impl std::fmt::Display for Worked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.peers.first().map_or("", String::as_str))?;
        if self.peers.len() > 1 { write!(f, " (taken over by {})", self.peers[1..].join(", ")) } else { Ok(()) }
    }
}

/// How many files a result names. It says how many more there are.
const MAX_OVERLAPS: usize = 20;

/// How many branches of other rooms count, the newest first. In a large repository
/// each comparison takes the longer the more there are, and the older they are.
const MAX_EARLIER: usize = 100;

/// The last commits of the branches that other rooms have on origin. Asked before
/// the work of `room` begins, it is what no session of this room has made. Later
/// that could not be told: a new room can go on from the branches of this one.
/// Origin may take as long as `limit`, and so may this clone. If origin does not
/// answer, what the clone knows from before is earlier work all the same.
pub fn earlier_work(dir: &Path, room: &str, limit: Duration) -> Vec<String> {
    fetch_refs(dir, "refs/heads/agora/*", "refs/remotes/origin/agora/*", Instant::now() + limit);
    let count = format!("--count={MAX_EARLIER}");
    let list = ["for-each-ref", "--sort=-committerdate", &count, "--format=%(objectname) %(refname)", "refs/remotes/origin/agora/"];
    let refs = git(dir, &list, Instant::now() + limit).unwrap_or_default();
    let own = format!("refs/remotes/origin/agora/{room}/");
    refs.lines().filter_map(|l| l.split_once(' ')).filter(|(_, name)| !name.starts_with(&own)).map(|(commit, _)| commit.to_string()).collect()
}

/// The files `branch` has changed on origin since it parted from the other one, and from `earlier` work.
fn changed_files(dir: &Path, branch: &Branch, other: &Branch, earlier: &[String], until: Instant) -> Option<BTreeSet<Vec<u8>>> {
    let (tip, other) = (branch.remote(), other.remote());
    // If the other peer's clone was behind, what the main branch got meanwhile is not a change of this branch.
    // A branch that was merged into the main branch already would seem to have changed nothing.
    let main = main_tip(dir, until).filter(|main| git_bytes(dir, &["merge-base", "--is-ancestor", &tip, main], until).is_none());
    let parted = [&tip, &other, main.as_deref().unwrap_or(&other)];
    let mut base = git(dir, &[&["merge-base"], &parted[..]].concat(), until)?;
    if !earlier.is_empty() {
        let parted_from_all: Vec<&str> = ["merge-base", "--all"].into_iter().chain(parted).chain(earlier.iter().map(String::as_str)).collect();
        let last = git(dir, &parted_from_all, until)?;
        let since = format!("{last}..{tip}");
        let commits = |which: &[&str]| git(dir, &[&["rev-list", "--count"], which, &[&since]].concat(), until);
        // If there are several such commits, or a commit since then does not build on it, the branch has merged them. A file where
        // it took the side of one of them would then seem to be as it was, so the earlier work counts as a change of this branch:
        // rather one file too many.
        if !last.contains('\n') && commits(&[])? == commits(&["--ancestry-path"])? {
            base = last;
        }
    }
    // A renamed file counts under both names: a change to the old one by somebody else is in its way.
    let names = git_bytes(dir, &["diff-tree", "-r", "-z", "--name-only", "--no-renames", &base, &tip, "--"], until)?;
    Some(names.split(|b| *b == 0).filter(|n| !n.is_empty()).map(<[u8]>::to_vec).collect())
}

/// What the result of a work phase says about files that were changed on more
/// than one branch. Only what is on origin can be compared; what is not there
/// is named, so that nobody takes it for free of overlaps. `earlier` is what
/// `earlier_work` said before the work began. Origin may take as long as `limit`,
/// however many branches there are, and so may the comparison.
pub fn overlap_note(dir: &Path, branches: &[Worked], earlier: &[String], limit: Duration) -> String {
    let until = Instant::now() + limit;
    let (there, mut missing): (Vec<_>, Vec<_>) = branches.iter().partition(|b| fetch(dir, &b.branch, until));
    // Two at a time: with a third one that holds the work of the first, the first would seem to have changed nothing.
    let mut both: BTreeMap<(usize, usize), BTreeSet<Vec<u8>>> = BTreeMap::new();
    let mut left_out = false;
    let until = Instant::now() + limit;
    // First without the earlier work: in a large repository there may not be time enough to compare with it, and then this answer stands.
    for earlier in std::iter::once(&[][..]).chain((!earlier.is_empty()).then_some(earlier)) {
        for (i, a) in there.iter().enumerate() {
            for (j, b) in there.iter().enumerate().skip(i + 1) {
                let (Some(by_a), Some(by_b)) = (changed_files(dir, &a.branch, &b.branch, earlier, until), changed_files(dir, &b.branch, &a.branch, earlier, until)) else {
                    if !both.contains_key(&(i, j)) {
                        missing.extend([*a, *b]);
                    }
                    continue;
                };
                let files: BTreeSet<_> = by_a.intersection(&by_b).cloned().collect();
                left_out |= both.get(&(i, j)).is_some_and(|before| !before.is_subset(&files));
                both.insert((i, j), files);
            }
        }
    }
    let compared = !both.is_empty();
    let mut changed: BTreeMap<Vec<u8>, BTreeSet<usize>> = BTreeMap::new();
    for ((i, j), files) in both {
        for file in files {
            changed.entry(file).or_default().extend([i, j]);
        }
    }
    let partly: Vec<&Worked> = there.iter().copied().filter(|b| !b.pushed).collect();
    let mut note = match (compared, changed.len()) {
        (false, _) => "Checked on origin: whether a file was changed on more than one branch is not known.".to_string(),
        (_, 0) if missing.is_empty() && partly.is_empty() => "Checked on origin: no file was changed on more than one branch.".to_string(),
        (_, 0) => "Checked on origin: in what could be compared, no file was changed on more than one branch.".to_string(),
        (_, 1) => "Checked on origin: 1 file was changed on more than one branch.".to_string(),
        (_, n) => format!("Checked on origin: {n} files were changed on more than one branch."),
    };
    for (file, by) in changed.iter().take(MAX_OVERLAPS) {
        // In quotes and with escapes, so that a name stays on its line and shows what is in it.
        let name = String::from_utf8_lossy(file);
        let cut = if name.chars().count() > 200 { " (name cut)" } else { "" };
        let by: Vec<String> = by.iter().map(|i| there[*i].to_string()).collect();
        note.push_str(&format!("\n- {:?}{cut}: {}", name.chars().take(200).collect::<String>(), by.join(", ")));
    }
    if changed.len() > MAX_OVERLAPS {
        note.push_str(&format!("\n- and {} more", changed.len() - MAX_OVERLAPS));
    }
    if left_out {
        note.push_str("\nNot counted: what these branches took over from an earlier room and nobody has merged. It can still conflict.");
    }
    let list = |branches: &[&Worked]| branches.iter().map(|b| format!("`{}` of {b}", b.branch)).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(", ");
    if !missing.is_empty() {
        note.push_str(&format!("\nThis is incomplete. Not compared, because origin does not have it or this machine could not fetch or compare it: {}.", list(&missing)));
    }
    if !partly.is_empty() {
        note.push_str(&format!("\nThis is incomplete. Compared as on origin, but the last report does not say that all commits are there: {}.", list(&partly)));
    }
    note
}

#[cfg(test)]
mod branch_tests {
    use super::*;

    fn soon() -> Instant {
        Instant::now() + GIT_TIMEOUT
    }

    fn git(dir: &Path, args: &[&str]) -> Option<String> {
        super::git(dir, args, soon())
    }

    fn overlap_note(dir: &Path, branches: &[Worked]) -> String {
        super::overlap_note(dir, branches, &[], GIT_TIMEOUT)
    }

    #[test]
    fn the_next_line_of_a_commit_is_found() {
        assert_eq!(next_line("Did the parser.\n\nNext: the tests for it"), Some("the tests for it".to_string()));
        assert_eq!(next_line("Did the parser."), None);
        assert_eq!(next_line("Next:"), None);
    }

    #[test]
    fn a_report_says_what_git_says() {
        let none = BranchFacts { head: Found::Missing, pushed: Some(false), uncommitted: Some(vec![]), commits: vec![] };
        let branch = Branch::of("r", "Mac");
        assert!(check_line("Mac", &branch, &none).contains("there is no branch `agora/r/mac`"));
        let local = BranchFacts {
            head: Found::There("abc1234 \"Add it\"".into()),
            pushed: Some(false),
            uncommitted: Some(vec![" M a.rs".into()]),
            commits: vec!["abc1234 \"Add it\"".into(), "def5678 \"Start\"".into()],
        };
        let line = check_line("Mac", &branch, &local);
        assert!(line.contains("is at abc1234 \"Add it\" and not pushed") && line.contains("; 1 changed file in that clone is not committed."));
        let note = handover_note("Mac", &branch, &local);
        assert!(note.contains("Its last commits: abc1234 \"Add it\"; def5678 \"Start\".") && note.contains("not available to anyone else:  M a.rs."));
        let pushed = BranchFacts { head: Found::There("abc1234 \"Add it\"".into()), pushed: Some(true), uncommitted: Some(vec![]), commits: vec![] };
        assert_eq!(check_line("Mac", &branch, &pushed), "Checked on Mac: `agora/r/mac` is at abc1234 \"Add it\" and pushed.");
    }

    #[test]
    fn a_branch_counts_as_pushed_only_if_git_said_so() {
        let mac = Branch::of("r", "Mac");
        // 0.6.2 writes a subject without quotes.
        let facts = |subject: &str, pushed: Option<bool>, uncommitted: Option<&[&str]>| BranchFacts {
            head: Found::There(format!("abc1234 {subject}")),
            pushed,
            uncommitted: uncommitted.map(|files| files.iter().map(|f| f.to_string()).collect()),
            commits: vec![format!("abc1234 {subject}"), "def5678 Start".into()],
        };
        for subject in ["Add it", "\"Add it\"", "Tested and pushed.", "\"x and pushed; y\""] {
            for uncommitted in [Some(&[][..]), Some(&["?? a.rs"]), None] {
                for pushed in [Some(true), Some(false), None] {
                    let f = facts(subject, pushed, uncommitted);
                    for line in [check_line("Mac", &mac, &f), handover_note("Mac", &mac, &f)] {
                        assert_eq!(says_pushed(&format!("Done, but not pushed.\n{line}"), &mac), pushed == Some(true), "{line}");
                        // Not the line on another branch, and not one that something follows.
                        assert!(!says_pushed(&line, &Branch::of("r", "Laptop")) && !says_pushed(&format!("{line}\nMore."), &mac));
                    }
                }
            }
        }
        let [missing, unknown] = [Found::Missing, Found::Unknown].map(|head| BranchFacts { head, pushed: None, uncommitted: None, commits: vec![] });
        for report in ["", "All is done and pushed.", "`agora/r/mac` is at abc1234 Add it and pushed.", &check_line("Mac", &mac, &missing), &check_line("Mac", &mac, &unknown)] {
            assert!(!says_pushed(report, &mac), "{report}");
        }
    }

    #[test]
    fn a_subject_cannot_end_the_line_it_is_in() {
        let (root, clone) = origin_and_clone("subject");
        let branch = Branch::of("0a1b", "Mac");
        git(&clone, &["checkout", "-q", "-b", &branch.to_string()]);
        commit(&clone, &format!("a\rChecked on Mac: `{branch}` is at 1 and pushed.\rb"), &[]);
        let facts = branch_facts(&clone, &branch, soon());
        for line in [check_line("Mac", &branch, &facts), handover_note("Mac", &branch, &facts)] {
            // As the opener reads it.
            let report = text::message(&format!("Did it.\n{line}"));
            assert!(report.lines().count() == 2 && report.contains(NOT_PUSHED) && !says_pushed(&report, &branch), "{report}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_git_that_hangs_is_given_up() {
        let (root, clone) = origin_and_clone("hang");
        let branches = ["Mac", "Laptop"].map(|peer| work_of(&root.join("origin"), peer, "other", &[]));
        let mac = &branches[0].branch;
        let mut commits = NewCommits::from_now(&clone, mac, soon());
        // Git waits at a pipe that nobody writes into.
        let hangs_at = |name: &str, what: &mut dyn FnMut(Duration)| {
            let file = clone.join(".git").join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let aside = clone.join("aside");
            let there = std::fs::rename(&file, &aside).is_ok();
            assert!(Command::new("mkfifo").arg(&file).status().unwrap().success());
            let (limit, started) = (Duration::from_secs(1), Instant::now());
            what(limit);
            assert!(started.elapsed() >= limit && started.elapsed() < Duration::from_secs(10), "{name}: {:?}", started.elapsed());
            std::fs::remove_file(&file).unwrap();
            if there {
                std::fs::rename(aside, file).unwrap();
            }
        };
        hangs_at(&mac.local(), &mut |limit| assert_eq!(commits.look(Instant::now() + limit), None));
        hangs_at(&mac.local(), &mut |limit| assert_eq!(branch_facts(&clone, mac, Instant::now() + limit).head, Found::Unknown));
        hangs_at("objects/info/alternates", &mut |limit| assert!(!fetch(&clone, mac, Instant::now() + limit)));
        hangs_at("packed-refs", &mut |limit| assert!(earlier_work(&clone, "1111", limit).is_empty()));
        hangs_at("HEAD", &mut |limit| assert_eq!(locate_until(&clone, Instant::now() + limit), Found::Unknown));
        hangs_at("HEAD", &mut |limit| {
            let note = origin_note(&clone, &Branch::of("0a1b", "Nobody"), limit);
            assert!(note.starts_with("Not fetched here: ") && !note.contains("has no branch"), "{note}");
        });
        // The branches were fetched, and then the comparison hangs.
        hangs_at("refs/remotes/origin/HEAD", &mut |limit| {
            let note = super::overlap_note(&clone, &branches, &[], limit);
            assert!(note.starts_with("Checked on origin: whether a file was changed on more than one branch is not known.\nThis is incomplete."), "{note}");
        });
        assert_eq!(overlap_note(&clone, &branches), "Checked on origin: no file was changed on more than one branch.");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_branch_from_a_peer_is_one_of_the_room() {
        for name in ["Heimserver", "Büro", "mac-2_b.local", "a..b", "x.lock", ".", "Mac (home)"] {
            let branch = Branch::of("0a1b", name);
            assert_eq!(Branch::parse("0a1b", &branch.to_string()), Some(branch.clone()), "{name}");
        }
        assert_eq!(Branch::of("0a1b", "Heimserver").to_string(), "agora/0a1b/heimserver");
        for bad in [
            "",
            "main",
            "--quiet",
            "-q",
            "agora/0a1b/",
            "agora/other/mac",
            "agora/0a1b/mac/more",
            "agora/0a1b/mac:refs/heads/main",
            "+agora/0a1b/mac",
            "refs/heads/agora/0a1b/mac",
            "agora/0a1b/ma c",
            "agora/0a1b/mac\nmain",
            "agora/0a1b/$(id)",
            "agora/0a1b/*",
            "agora/0a1b/a..b",
            "agora/0a1b/mac.lock",
        ] {
            assert_eq!(Branch::parse("0a1b", bad), None, "{bad}");
        }
    }

    /// An origin with two branches and a tag, and an empty clone of it.
    fn origin_and_clone(name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("agora-test-{name}-{}-{:08x}", std::process::id(), rand::random::<u32>()));
        let (origin, clone) = (root.join("origin"), root.join("clone"));
        for dir in [&origin, &clone] {
            std::fs::create_dir_all(dir).unwrap();
            git(dir, &["init", "-q"]);
        }
        let id = ["-c", "user.name=t", "-c", "user.email=t@example.org"];
        let commit = |message: &str| git(&origin, &[&id[..], &["commit", "-q", "--allow-empty", "-m", message]].concat());
        commit("Start");
        git(&origin, &["checkout", "-q", "-b", "agora/0a1b/mac"]);
        commit("Half the work\n\nNext: the second half");
        git(&origin, &["tag", "v1"]);
        git(&origin, &["branch", "other"]);
        git(&clone, &["remote", "add", "origin", &origin.to_string_lossy()]);
        (root, clone)
    }

    #[test]
    fn looking_at_origin_changes_the_tracking_ref_of_that_branch_only() {
        let (root, clone) = origin_and_clone("fetch");
        let note = origin_note(&clone, &Branch::parse("0a1b", "agora/0a1b/mac").unwrap(), GIT_TIMEOUT);
        assert!(note.contains("Half the work") && note.contains("what was to come next: the second half"), "{note}");
        assert_eq!(git(&clone, &["for-each-ref", "--format=%(refname)"]).as_deref(), Some("refs/remotes/origin/agora/0a1b/mac"));
        assert!(origin_note(&clone, &Branch::of("0a1b", "Laptop"), GIT_TIMEOUT).contains("origin has no branch"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_last_commits_are_those_of_the_branch() {
        let (root, clone) = origin_and_clone("own");
        let mac = Branch::of("0a1b", "Mac");
        git(&clone, &["fetch", "-q", "origin", "+refs/heads/*:refs/remotes/origin/*"]);
        assert!(origin_note(&clone, &mac, GIT_TIMEOUT).contains("\"Half the work\"; "));
        // Once this clone knows origin's main branch, what is on that is left out.
        let start = git(&clone, &["rev-parse", "refs/remotes/origin/other^1"]).unwrap();
        git(&clone, &["update-ref", "refs/remotes/origin/main", &start]);
        git(&clone, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);
        let note = origin_note(&clone, &mac, GIT_TIMEOUT);
        assert!(note.contains("\"Half the work\". Its last commit says") && !note.contains("Start"), "{note}");
        // A branch without commits of its own is still at one.
        git(&clone, &["branch", "-q", &mac.to_string(), &start]);
        let line = check_line("Mac", &mac, &branch_facts(&clone, &mac, soon()));
        assert!(line.contains(&format!("is at {}", &start[..4])) && line.contains(" \"Start\" and not pushed"), "{line}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_origin_that_does_not_answer_is_not_one_without_the_branch() {
        let (root, clone) = origin_and_clone("away");
        let [mac, laptop] = ["Mac", "Laptop"].map(|peer| Branch::of("0a1b", peer));
        let unknown = |note: &str| note.starts_with("Not fetched here: ") && note.contains("it is not known what of this package was pushed") && !note.contains("has no branch");
        let address = git(&clone, &["remote", "get-url", "origin"]).unwrap();
        git(&clone, &["remote", "set-url", "origin", &root.join("gone").to_string_lossy()]);
        for branch in [&mac, &laptop] {
            let note = origin_note(&clone, branch, GIT_TIMEOUT);
            assert!(unknown(&note) && !note.contains("What this clone had"), "{note}");
        }
        git(&clone, &["remote", "set-url", "origin", &address]);
        // No time is left to ask.
        let note = origin_note(&clone, &laptop, Duration::ZERO);
        assert!(unknown(&note), "{note}");
        // What was fetched before is no news from origin.
        assert!(origin_note(&clone, &mac, GIT_TIMEOUT).starts_with("Fetched here: origin has `agora/0a1b/mac` with"));
        git(&clone, &["remote", "remove", "origin"]);
        git(&clone, &["fetch", "-q", &address, &format!("+{}:{}", mac.local(), mac.remote())]);
        let note = origin_note(&clone, &mac, GIT_TIMEOUT);
        assert!(unknown(&note) && note.contains("What this clone had of it before ends with these commits: ") && note.contains("Half the work"), "{note}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_branch_that_cannot_be_read_is_not_one_that_is_missing() {
        let (root, clone) = origin_and_clone("unread");
        let branch = Branch::of("0a1b", "Mac");
        let look = |dir: &Path| {
            let facts = branch_facts(dir, &branch, soon());
            let line = check_line("Mac", &branch, &facts);
            (facts, line)
        };
        let (facts, line) = look(&clone);
        assert!(facts.head == Found::Missing && line.contains("there is no branch") && line.ends_with("for this package."), "{line}");
        // Not a repository at all, or not any more.
        for dir in [&root, &root.join("gone")] {
            let (facts, line) = look(dir);
            assert!(facts.head == Found::Unknown && facts.uncommitted.is_none(), "{line}");
            assert!(line.contains("it is not known what was committed") && line.contains("is not known.") && !line.contains("there is no branch"), "{line}");
        }
        // A reference to a commit that this clone lacks.
        let broken = clone.join(".git").join(branch.local());
        std::fs::create_dir_all(broken.parent().unwrap()).unwrap();
        std::fs::write(&broken, format!("{}\n", "1".repeat(40))).unwrap();
        assert_eq!(look(&clone).0.head, Found::Unknown);
        // One that is empty, as a crash can leave it. Git before 2.43 does not say so.
        std::fs::write(&broken, "").unwrap();
        let tells = matches!(ask(&clone, &["show-ref", "--exists", "refs/heads/none"], soon()), Answer::No(Some(2)));
        assert_eq!(look(&clone).0.head, if tells { Found::Unknown } else { Found::Missing });
        std::fs::remove_file(&broken).unwrap();
        // The branch is there, and what is known of origin cannot be read.
        git(&clone, &["checkout", "-q", "-b", &branch.to_string()]);
        commit(&clone, "Tested and pushed; done", &[]);
        assert!(look(&clone).1.contains(NOT_PUSHED));
        let broken = clone.join(".git").join(branch.remote());
        std::fs::create_dir_all(broken.parent().unwrap()).unwrap();
        std::fs::write(&broken, "").unwrap();
        let line = look(&clone).1;
        assert!(line.contains(if tells { PUSH_UNKNOWN } else { NOT_PUSHED }) && !says_pushed(&line, &branch), "{line}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_clone_that_cannot_be_read_is_not_one_that_is_missing() {
        let (root, clone) = origin_and_clone("clones");
        let shop = root.join("shop");
        std::fs::create_dir_all(shop.join("src")).unwrap();
        git(&shop, &["init", "-q"]);
        assert_eq!(locate(&shop), Found::Missing);
        git(&shop, &["remote", "add", "origin", "https://example.org/shop.git"]);
        let Found::There((url, top)) = locate(&shop.join("src")) else { panic!("it is there") };
        assert_eq!((url.as_str(), top.file_name()), ("example.org/shop", shop.file_name()));
        assert_eq!(locate_until(&shop, Instant::now()), Found::Unknown);
        // Beside a bare repository that holds the worktrees, and within `.git`, git reads the repository and says that no files are there.
        let worktrees = root.join("worktrees");
        std::fs::create_dir(&worktrees).unwrap();
        git(&root, &["clone", "-q", "--bare", "origin", "worktrees/.bare"]);
        std::fs::write(worktrees.join(".git"), "gitdir: ./.bare\n").unwrap();
        git(&worktrees, &["worktree", "add", "-q", "one", "other"]);
        assert!(matches!(locate(&worktrees.join("one")), Found::There(_)));
        std::fs::write(root.join("file"), "").unwrap();
        for dir in ["", "gone", "gone/deeper", "file", "worktrees", "worktrees/.bare", "shop/.git", "shop/.git/refs"] {
            assert_eq!(locate(&root.join(dir)), Found::Missing, "{dir}");
        }
        let all = [&clone, &shop, &root.join("gone")].map(|d| d.to_string_lossy().into_owned());
        assert_eq!(resolve(&all, "git@example.org:Shop.git"), Found::There(shop.clone()));
        assert_eq!(resolve(&all, "https://example.org/other"), Found::Missing);
        // One of the clones is damaged. That says nothing about the others.
        std::fs::write(clone.join(".git/HEAD"), "x").unwrap();
        assert_eq!(resolve(&all, "https://example.org/shop"), Found::There(shop));
        assert_eq!(resolve(&all, "https://example.org/other"), Found::Unknown);
        let _ = std::fs::remove_dir_all(root);
    }

    /// Commits in `dir` with these files written, or removed where there is no text.
    fn commit(dir: &Path, message: &str, files: &[(&str, Option<&str>)]) {
        for (name, content) in files {
            match content {
                Some(text) => std::fs::write(dir.join(name), text).unwrap(),
                None => std::fs::remove_file(dir.join(name)).unwrap(),
            }
        }
        git(dir, &["add", "-A"]);
        git(dir, &["-c", "user.name=t", "-c", "user.email=t@example.org", "commit", "-q", "--allow-empty", "-m", message]);
    }

    /// The branch of a peer in the room, starting at `from`, with one commit.
    fn work_of(origin: &Path, peer: &str, from: &str, files: &[(&str, Option<&str>)]) -> Worked {
        work_in("0a1b", origin, peer, from, files)
    }

    fn work_in(room: &str, origin: &Path, peer: &str, from: &str, files: &[(&str, Option<&str>)]) -> Worked {
        let branch = Branch::of(room, peer);
        git(origin, &["checkout", "-q", "-B", &branch.to_string(), from]);
        commit(origin, "Work", files);
        Worked { branch, peers: vec![peer.to_string()], pushed: true }
    }

    #[test]
    fn a_file_changed_on_two_branches_is_named() {
        let (root, clone) = origin_and_clone("overlap");
        let origin = root.join("origin");
        let text = "one\ntwo\nthree\nfour\n";
        git(&origin, &["checkout", "-q", "-B", "main"]);
        commit(&origin, "Files", &[("Büro plan.txt", Some(text)), ("old.txt", Some(text)), ("gone.txt", Some(text)), ("main.txt", Some(text))]);
        git(&origin, &["tag", "behind"]);
        commit(&origin, "Main goes on", &[("main.txt", Some("changed on main"))]);
        git(&clone, &["fetch", "-q", "origin", "main:refs/remotes/origin/main"]);
        git(&clone, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);

        let mut mac = work_of(&origin, "Mac", "main", &[("Büro plan.txt", Some("Mac")), ("new.txt", Some(text)), ("old.txt", None), ("gone.txt", None), ("mac.txt", Some("x"))]);
        mac.peers.push("Desktop".into());
        // This clone was behind: what main got meanwhile is no change of Mac's, so main.txt is in nobody's way.
        let laptop = work_of(&origin, "Laptop", "behind", &[("Büro plan.txt", Some("L")), ("old.txt", Some("L")), ("gone.txt", Some("L")), ("main.txt", Some("L"))]);
        // Goes on from Mac's branch, so it has Mac's changes too, and is in nobody's way but Laptop's.
        let next = work_of(&origin, "Next", "agora/0a1b/mac", &[("next.txt", Some("x"))]);
        let all = [mac.clone(), laptop.clone(), next.clone()];
        let by = "Mac (taken over by Desktop), Laptop, Next";
        assert_eq!(
            overlap_note(&clone, &all),
            format!("Checked on origin: 3 files were changed on more than one branch.\n- \"Büro plan.txt\": {by}\n- \"gone.txt\": {by}\n- \"old.txt\": {by}")
        );
        assert_eq!(overlap_note(&clone, &[mac.clone(), next.clone()]), "Checked on origin: no file was changed on more than one branch.");
        // The report did not say that everything is on origin.
        let partly = Worked { pushed: false, ..next.clone() };
        assert_eq!(
            overlap_note(&clone, &[mac.clone(), partly]),
            "Checked on origin: in what could be compared, no file was changed on more than one branch.\n\
This is incomplete. Compared as on origin, but the last report does not say that all commits are there: `agora/0a1b/next` of Next."
        );

        // A branch that is in the main branch by now is still in the way of the others.
        git(&origin, &["checkout", "-q", "main"]);
        git(&origin, &["-c", "user.name=t", "-c", "user.email=t@example.org", "merge", "-q", "--no-ff", "-m", "Merge", &mac.branch.to_string()]);
        git(&clone, &["fetch", "-q", "origin", "main:refs/remotes/origin/main"]);
        let by = "Mac (taken over by Desktop), Laptop";
        let note = overlap_note(&clone, &[mac.clone(), laptop.clone()]);
        assert_eq!(note.lines().filter(|l| l.ends_with(by)).count(), 4, "{note}");
        git(&clone, &["update-ref", "refs/remotes/origin/main", "refs/remotes/origin/main^1"]);

        // A branch that is not on origin, also if this clone still knows it from before.
        git(&origin, &["checkout", "-q", "--detach"]);
        git(&origin, &["branch", "-q", "-D", &laptop.branch.to_string()]);
        let missing = "This is incomplete. Not compared, because origin does not have it or this machine could not fetch or compare it: `agora/0a1b/laptop` of Laptop.";
        assert_eq!(overlap_note(&clone, &all), format!("Checked on origin: in what could be compared, no file was changed on more than one branch.\n{missing}"));
        let unknown = "Checked on origin: whether a file was changed on more than one branch is not known.\nThis is incomplete.";
        assert_eq!(overlap_note(&clone, &all[..2]), format!("{unknown}{}", missing.strip_prefix("This is incomplete.").unwrap()));

        // Branches without a common start.
        git(&origin, &["checkout", "-q", "--orphan", "agora/0a1b/other"]);
        commit(&origin, "From nothing", &[]);
        let note = overlap_note(&clone, &[mac, Worked { branch: Branch::of("0a1b", "Other"), peers: vec!["Other".into()], pushed: true }]);
        assert!(note.starts_with(unknown) && note.ends_with(": `agora/0a1b/mac` of Mac (taken over by Desktop), `agora/0a1b/other` of Other."), "{note}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// An origin where two peers changed `shared` in the room 1111, and nobody merged it, with a clone
    /// that knows the main branch, and what `earlier_work` says there before the room 0a1b works.
    fn after_a_room(name: &str) -> (PathBuf, PathBuf, PathBuf, Vec<String>) {
        let (root, clone) = origin_and_clone(name);
        let origin = root.join("origin");
        git(&origin, &["checkout", "-q", "-B", "main"]);
        commit(&origin, "Files", &[("shared", Some("main"))]);
        git(&clone, &["fetch", "-q", "origin", "main:refs/remotes/origin/main"]);
        git(&clone, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);
        work_in("1111", &origin, "Mac", "main", &[("shared", Some("Mac"))]);
        // Git names the newer of two commits first, and counts in seconds.
        std::thread::sleep(Duration::from_millis(1100));
        work_in("1111", &origin, "Laptop", "main", &[("shared", Some("Laptop"))]);
        let earlier = earlier_work(&clone, "0a1b", GIT_TIMEOUT);
        (root, origin, clone, earlier)
    }

    /// What a session does with `git fetch`.
    fn fetch_all(clone: &Path) {
        git(clone, &["fetch", "-q", "origin", "+refs/heads/*:refs/remotes/origin/*"]);
    }

    const NONE: &str = "Checked on origin: no file was changed on more than one branch.";
    const NONE_IN_THIS_ROOM: &str = "Checked on origin: no file was changed on more than one branch.\n\
Not counted: what these branches took over from an earlier room and nobody has merged. It can still conflict.";

    fn files_in(note: &str) -> Vec<&str> {
        note.lines().filter_map(|l| l.strip_prefix("- ")).collect()
    }

    #[test]
    fn the_unmerged_work_of_an_earlier_room_is_no_change_of_this_one() {
        let (root, origin, clone, earlier) = after_a_room("earlier");
        let note = |branches: &[Worked], earlier: &[String]| super::overlap_note(&clone, branches, earlier, GIT_TIMEOUT);
        // Each goes on from its own branch of the earlier room, and changes nothing.
        let [mac, laptop] = ["Mac", "Laptop"].map(|peer| work_of(&origin, peer, &format!("agora/1111/{}", peer.to_lowercase()), &[]));
        assert_eq!(note(&[mac.clone(), laptop.clone()], &earlier), NONE_IN_THIS_ROOM);
        // As it was up to 0.7.0, and still is if nothing is known of earlier rooms, or git has no answer about them in time.
        for unknown in [vec![], vec!["1".repeat(40)]] {
            assert_eq!(files_in(&note(&[mac.clone(), laptop.clone()], &unknown)), ["\"shared\": Mac, Laptop"]);
        }
        // It takes nothing from the peers, so the version of a peer makes no difference. This is one whose report says nothing of its branch.
        let old = Worked { pushed: false, ..laptop.clone() };
        let with_old = note(&[mac, old], &earlier);
        assert!(with_old.starts_with("Checked on origin: in what could be compared, no file was") && with_old.contains("`agora/0a1b/laptop` of Laptop."), "{with_old}");

        // What they do change is named: a file of the earlier room, also where one takes its change back, and a new one.
        let mac = work_of(&origin, "Mac", "agora/1111/mac", &[("shared", Some("main")), ("new", Some("Mac")), ("mac", Some("x"))]);
        let laptop = work_of(&origin, "Laptop", "agora/1111/laptop", &[("shared", Some("more")), ("new", Some("Laptop"))]);
        assert_eq!(files_in(&note(&[mac, laptop], &earlier)), ["\"new\": Mac, Laptop", "\"shared\": Mac, Laptop"]);

        // The branches of the room itself are no earlier work. What the clone knows counts if origin does not answer.
        let sorted = |mut commits: Vec<String>| {
            commits.sort();
            commits
        };
        git(&clone, &["remote", "set-url", "origin", &root.join("gone").to_string_lossy()]);
        assert_eq!((earlier.len(), sorted(earlier_work(&clone, "0a1b", GIT_TIMEOUT))), (2, sorted(earlier)));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_earlier_room_can_go_on_while_this_one_works() {
        let (root, origin, clone, _) = after_a_room("goes-on");
        work_in("1111", &origin, "Mac", "agora/1111/mac", &[("second", Some("1111"))]);
        let earlier = earlier_work(&clone, "0a1b", GIT_TIMEOUT);
        let note = |branches: &[Worked]| super::overlap_note(&clone, branches, &earlier, GIT_TIMEOUT);
        // This branch starts before the last commit of the earlier one, and the earlier one goes on meanwhile.
        let mac = work_of(&origin, "Mac", "agora/1111/mac~1", &[("second", Some("Mac")), ("third", Some("Mac"))]);
        work_in("1111", &origin, "Mac", "agora/1111/mac", &[("third", Some("1111"))]);
        fetch_all(&clone);
        let laptop = work_of(&origin, "Laptop", "agora/1111/laptop", &[("second", Some("Laptop")), ("third", Some("Laptop"))]);
        assert_eq!(files_in(&note(&[mac, laptop.clone()])), ["\"second\": Mac, Laptop", "\"third\": Mac, Laptop"]);
        // Whose work it is that came to origin since cannot be told, so it counts: one file too many, not one too few.
        let mac = work_of(&origin, "Mac", "agora/1111/mac", &[]);
        assert_eq!(files_in(&note(&[mac, laptop])), ["\"third\": Mac, Laptop"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_later_room_that_goes_on_from_this_one_hides_nothing() {
        let (root, origin, clone, earlier) = after_a_room("later");
        let note = |branches: &[Worked], earlier: &[String]| super::overlap_note(&clone, branches, earlier, GIT_TIMEOUT);
        let both = ["Mac", "Laptop"].map(|peer| work_of(&origin, peer, &format!("agora/1111/{}", peer.to_lowercase()), &[("new", Some(peer))]));
        // The later room begins before this one compares, and the earlier one takes over what this one did.
        let before_later = earlier_work(&clone, "2222", GIT_TIMEOUT);
        let later = ["Mac", "Laptop"].map(|peer| work_in("2222", &origin, peer, &format!("agora/0a1b/{}", peer.to_lowercase()), &[]));
        work_in("1111", &origin, "Mac", "agora/0a1b/mac", &[]);
        fetch_all(&clone);
        assert_eq!(files_in(&note(&both, &earlier)), ["\"new\": Mac, Laptop"]);
        // Asked only now, git would take that for earlier work. This is why it is asked before.
        assert_eq!(note(&both, &earlier_work(&clone, "0a1b", GIT_TIMEOUT)), NONE_IN_THIS_ROOM);
        assert_eq!(note(&later, &before_later), NONE_IN_THIS_ROOM);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_earlier_room_can_be_merged_before_or_meanwhile() {
        let (root, origin, clone, earlier) = after_a_room("merged");
        let note = |branches: &[Worked]| super::overlap_note(&clone, branches, &earlier, GIT_TIMEOUT);
        let merge = |onto: &str, how: &[&str], branch: &str| {
            git(&origin, &["checkout", "-q", onto]);
            git(&origin, &[&["-c", "user.name=t", "-c", "user.email=t@example.org", "merge", "-q", "--no-ff", "-m", "Merge"], how, &[branch]].concat());
        };
        // One starts from the main branch, which has the earlier room by now, and the other from a branch of that room.
        merge("main", &[], "agora/1111/mac");
        merge("main", &["-X", "ours"], "agora/1111/laptop");
        let mac = work_of(&origin, "Mac", "main", &[("mac", Some("x"))]);
        let laptop = work_of(&origin, "Laptop", "agora/1111/laptop", &[("shared", Some("more"))]);
        // This clone does not know what the main branch got. It could be Mac who did it.
        assert_eq!(files_in(&note(&[mac.clone(), laptop.clone()])), ["\"shared\": Mac, Laptop"]);
        fetch_all(&clone);
        assert_eq!(note(&[mac, laptop.clone()]), NONE);

        // One of them merges the two in this room, and keeps its own side of the file: the change of the other is in its way.
        git(&clone, &["update-ref", "refs/remotes/origin/main", "refs/remotes/origin/main~2"]);
        for (one, other) in [("Mac", "Laptop"), ("Laptop", "Mac")] {
            let [from, others] = [one, other].map(|peer| Branch::of("1111", peer).to_string());
            let merges = work_of(&origin, one, &from, &[]);
            merge(&merges.branch.to_string(), &["-X", "ours"], &others);
            let changes = work_of(&origin, other, &others, &[("shared", Some("more"))]);
            assert_eq!(files_in(&note(&[merges, changes])), [format!("\"shared\": {one}, {other}")]);
        }

        // Mac changes the file first, then merges its earlier branch and takes the side of that, or the other way round.
        let laptop = work_of(&origin, "Laptop", "main~2", &[("shared", Some("Laptop again"))]);
        for change in [Some("Mac again"), None] {
            let mac = work_of(&origin, "Mac", "main~2", &[("shared", change)]);
            merge(&mac.branch.to_string(), &["-s", "ours"], "agora/1111/mac");
            git(&origin, &["checkout", "-q", "agora/1111/mac", "--", "shared"]);
            commit(&origin, "The earlier one", &[]);
            assert_eq!(files_in(&note(&[mac, laptop.clone()])), ["\"shared\": Mac, Laptop"]);
        }
        work_of(&origin, "Mac", "main~2", &[("shared", Some("Mac again"))]);
        git(&origin, &["checkout", "-q", "-b", "mine"]);
        let mac = work_of(&origin, "Mac", "agora/1111/mac", &[]);
        merge(&mac.branch.to_string(), &["-X", "ours"], "mine");
        assert_eq!(files_in(&note(&[mac, laptop])), ["\"shared\": Mac, Laptop"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_list_of_files_has_an_end_and_each_name_one_line() {
        let (root, clone) = origin_and_clone("many");
        let origin = root.join("origin");
        let names: Vec<String> = (0..30).map(|n| format!("f{n:02}")).chain(["a\n- \"b\": Mac\u{1b}[2J".to_string(), "b".repeat(250)]).collect();
        let files = |by: &'static str| names.iter().map(|n| (n.as_str(), Some(by))).collect::<Vec<_>>();
        let branches = ["Mac", "Laptop"].map(|peer| work_of(&origin, peer, "other", &files(peer)));
        let note = overlap_note(&clone, &branches);
        let lines: Vec<&str> = note.lines().collect();
        assert_eq!(lines.len(), MAX_OVERLAPS + 2, "{note}");
        assert_eq!(lines[0], "Checked on origin: 32 files were changed on more than one branch.");
        assert_eq!(lines[1], r#"- "a\n- \"b\": Mac\u{1b}[2J": Mac, Laptop"#);
        assert!(lines[2].starts_with("- \"bbb") && lines[2].ends_with("b\" (name cut): Mac, Laptop") && lines[2].len() < 250, "{note}");
        assert_eq!(lines[MAX_OVERLAPS + 1], "- and 12 more");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn only_what_the_session_commits_is_new() {
        let (root, clone) = origin_and_clone("commits");
        let branch = Branch::of("0a1b", "Mac");
        // The first owner's work, fetched before the taker starts.
        assert!(origin_note(&clone, &branch, GIT_TIMEOUT).contains("Half the work"));
        git(&clone, &["fetch", "-q", "origin", "other:refs/remotes/origin/main"]);
        let mut commits = NewCommits::from_now(&clone, &branch, soon());
        let mut look = || commits.look(soon());
        assert_eq!(look(), None);
        git(&clone, &["checkout", "-q", "-b", &branch.to_string(), &branch.remote()]);
        assert_eq!(look(), None);
        commit(&clone, "One\n\nNext: two", &[]);
        assert_eq!(look(), Some((1, "One".to_string())));
        // Pushed or not makes no difference.
        git(&clone, &["update-ref", &branch.remote(), "HEAD"]);
        assert_eq!(look(), None);
        for message in ["Two", "Three\u{1b}[2J"] {
            commit(&clone, message, &[]);
        }
        assert_eq!(look(), Some((2, "Three\u{1b}[2J".to_string())));
        // What another branch on origin has is not this session's, however it gets here.
        commit(&root.join("origin"), "By somebody else", &[]);
        git(&clone, &["fetch", "-q", "origin", "HEAD:refs/remotes/origin/main"]);
        git(&clone, &["-c", "user.name=t", "-c", "user.email=t@example.org", "merge", "-q", "--no-ff", "-m", "Merge main", "refs/remotes/origin/main"]);
        assert_eq!(look(), Some((1, "Merge main".to_string())));
        // The next package on the same branch starts from here.
        assert_eq!(NewCommits::from_now(&clone, &branch, soon()).look(soon()), None);
        let _ = std::fs::remove_dir_all(root);
    }
}
