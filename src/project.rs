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

/// What git prints, if it succeeds before `until`. It never asks for a password.
fn git_bytes(dir: &Path, args: &[&str], until: Instant) -> Option<Vec<u8>> {
    let left = || until.checked_duration_since(Instant::now());
    left()?;
    let mut child =
        Command::new("git").arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = vec![];
        stdout.read_to_end(&mut out).map(|_| tx.send(out))
    });
    let out = left().and_then(|left| rx.recv_timeout(left).ok());
    while out.is_some() && left().is_some() {
        match child.try_wait() {
            Ok(Some(status)) => return out.filter(|_| status.success()),
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    // Not waited for here: on a drive that does not answer, even its end can take long.
    std::thread::spawn(move || child.wait());
    None
}

fn git(dir: &Path, args: &[&str], until: Instant) -> Option<String> {
    let out = git_bytes(dir, args, until)?;
    Some(String::from_utf8_lossy(&out).trim().to_string()).filter(|s| !s.is_empty())
}

/// The repository `start` lies in: normalized origin URL and top-level directory.
pub fn locate(start: &Path) -> Option<(String, PathBuf)> {
    let until = Instant::now() + GIT_TIMEOUT;
    let top = git(start, &["rev-parse", "--show-toplevel"], until)?;
    let url = git(Path::new(&top), &["remote", "get-url", "origin"], until)?;
    Some((normalize(&url), PathBuf::from(top)))
}

/// Reduces the usual spellings of a remote URL to `host/owner/repo`, so that
/// `git@github.com:Owner/Repo.git` and `https://github.com/owner/repo` match.
pub fn normalize(url: &str) -> String {
    let mut s = url.trim().to_lowercase();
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

/// The registered local clone of `url`, if this machine has one.
pub fn resolve(projects: &[String], url: &str) -> Option<PathBuf> {
    let wanted = normalize(url);
    projects.iter().map(PathBuf::from).find(|p| locate(p).is_some_and(|(u, _)| u == wanted))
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
    /// Short hash and subject of the branch's last commit; none if the branch does not exist here.
    pub head: Option<String>,
    /// The branch is on origin with the same commit, as far as this clone knows.
    pub pushed: bool,
    /// Changed files that are not committed.
    pub uncommitted: Vec<String>,
    /// The last commits of the branch, newest first.
    pub commits: Vec<String>,
}

/// The last commits of a branch, newest first: short hash and subject.
fn last_commits(dir: &Path, name: &str, until: Instant) -> Vec<String> {
    let out = git(dir, &["log", "--no-show-signature", "-4", "--format=%h %s", name, "--"], until).unwrap_or_default();
    // A subject can hold a character that ends a line. What is said about the branch has to stay on one.
    out.lines().map(|l| text::one_line(l, 2000)).collect()
}

/// Reads the facts. What git did not say before `until` is missing in them.
pub fn branch_facts(dir: &Path, branch: &Branch, until: Instant) -> BranchFacts {
    let name = branch.local();
    let local = git(dir, &["rev-parse", "--verify", "--quiet", &name], until);
    let remote = git(dir, &["rev-parse", "--verify", "--quiet", &branch.remote()], until);
    let commits = if local.is_some() { last_commits(dir, &name, until) } else { vec![] };
    BranchFacts {
        head: commits.first().cloned(),
        pushed: local.is_some() && local == remote,
        uncommitted: git(dir, &["status", "--short"], until).unwrap_or_default().lines().take(8).map(|l| l.trim().to_string()).collect(),
        commits,
    }
}

/// How `check_line` says that a machine has commits which origin has not.
const NOT_PUSHED: &str = "and not pushed: it exists on that machine only";

/// Whether a report ends with the line from git, and that says that all
/// commits of the branch are on origin. Without the line nobody knows: the
/// machine withheld the text, or its version adds none to such a report.
pub fn says_pushed(report: &str, branch: &Branch) -> bool {
    report.lines().last().is_some_and(|l| {
        let pushed = l.contains(" and pushed.") || l.contains(" and pushed;");
        l.starts_with("Checked on ") && l.contains(&format!(": `{branch}` is at ")) && pushed && !l.contains(NOT_PUSHED)
    })
}

/// One line for a report on a package.
pub fn check_line(who: &str, branch: &Branch, f: &BranchFacts) -> String {
    let branch_part = match (&f.head, f.pushed) {
        (None, _) => format!("there is no branch `{branch}` in its clone, so nothing was committed for this package"),
        (Some(head), true) => format!("`{branch}` is at {head} and pushed"),
        (Some(head), false) => format!("`{branch}` is at {head} {NOT_PUSHED}"),
    };
    let rest = match f.uncommitted.len() {
        0 => String::new(),
        1 => "; 1 changed file in that clone is not committed".to_string(),
        n => format!("; {n} changed files in that clone are not committed"),
    };
    format!("Checked on {who}: {branch_part}{rest}.")
}

/// What the taker of a package is told about the state its first owner left it in.
pub fn handover_note(who: &str, branch: &Branch, f: &BranchFacts) -> String {
    let mut note = check_line(who, branch, f);
    if f.commits.len() > 1 {
        note.push_str(&format!(" Its last commits: {}.", f.commits.join("; ")));
    }
    if !f.uncommitted.is_empty() {
        note.push_str(&format!(" Not committed, and so not available to anyone else: {}.", f.uncommitted.join(", ")));
    }
    note
}

/// Fetches one branch from origin. Changes the remote-tracking ref of that
/// branch and nothing else: no tags, no submodules. Returns whether origin has
/// the branch and gave it before `until`.
fn fetch(dir: &Path, branch: &Branch, until: Instant) -> bool {
    let refspec = format!("+{}:{}", branch.local(), branch.remote());
    git_bytes(dir, &["fetch", "-q", "--no-tags", "--no-recurse-submodules", "--", "origin", &refspec], until).is_some()
}

/// The line of a commit message that says what its author meant to do next.
fn next_line(body: &str) -> Option<String> {
    body.lines().rev().find_map(|l| l.trim().strip_prefix("Next:").map(|n| n.trim().to_string())).filter(|n| !n.is_empty())
}

/// What the taker of a package can fetch: the state of its branch on origin,
/// read on the taker's machine, so it does not depend on the peer that stopped.
pub fn origin_note(dir: &Path, branch: &Branch) -> String {
    fetch(dir, branch, Instant::now() + GIT_TIMEOUT);
    let (remote, until) = (branch.remote(), Instant::now() + GIT_TIMEOUT);
    if git(dir, &["rev-parse", "--verify", "--quiet", &remote], until).is_none() {
        return format!("Fetched here: origin has no branch `{branch}`, so nothing of this package was pushed. Start it from the plan.");
    }
    let commits = last_commits(dir, &remote, until).join("; ");
    let next = match git(dir, &["log", "-1", "--format=%b", &remote, "--"], until).as_deref().and_then(next_line) {
        Some(n) => format!(" Its last commit says what was to come next: {n}."),
        None => String::new(),
    };
    format!("Fetched here: origin has `{branch}` with these last commits: {commits}.{next} Go on from that; whatever else the first owner did is not there.")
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

/// The files `branch` has changed on origin since it parted from the other one.
fn changed_files(dir: &Path, branch: &Branch, other: &Branch, until: Instant) -> Option<BTreeSet<Vec<u8>>> {
    let (tip, other) = (branch.remote(), other.remote());
    // If the other peer's clone was behind, what the main branch got meanwhile is not a change of this branch.
    // A branch that was merged into the main branch already would seem to have changed nothing.
    let main = git(dir, &["rev-parse", "--verify", "--quiet", "refs/remotes/origin/HEAD"], until)
        .filter(|main| git_bytes(dir, &["merge-base", "--is-ancestor", &tip, main], until).is_none());
    let base = git(dir, &["merge-base", &tip, &other, main.as_deref().unwrap_or(&other)], until)?;
    // A renamed file counts under both names: a change to the old one by somebody else is in its way.
    let names = git_bytes(dir, &["diff-tree", "-r", "-z", "--name-only", "--no-renames", &base, &tip, "--"], until)?;
    Some(names.split(|b| *b == 0).filter(|n| !n.is_empty()).map(<[u8]>::to_vec).collect())
}

/// What the result of a work phase says about files that were changed on more
/// than one branch. Only what is on origin can be compared; what is not there
/// is named, so that nobody takes it for free of overlaps. Origin may take as
/// long as `limit`, however many branches there are, and so may the comparison.
pub fn overlap_note(dir: &Path, branches: &[Worked], limit: Duration) -> String {
    let until = Instant::now() + limit;
    let (there, mut missing): (Vec<_>, Vec<_>) = branches.iter().partition(|b| fetch(dir, &b.branch, until));
    // Two at a time: with a third one that holds the work of the first, the first would seem to have changed nothing.
    let mut changed: BTreeMap<Vec<u8>, BTreeSet<usize>> = BTreeMap::new();
    let mut compared = false;
    let until = Instant::now() + limit;
    for (i, a) in there.iter().enumerate() {
        for (j, b) in there.iter().enumerate().skip(i + 1) {
            let (Some(by_a), Some(by_b)) = (changed_files(dir, &a.branch, &b.branch, until), changed_files(dir, &b.branch, &a.branch, until)) else {
                missing.extend([*a, *b]);
                continue;
            };
            compared = true;
            for file in by_a.intersection(&by_b) {
                changed.entry(file.clone()).or_default().extend([i, j]);
            }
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
        super::overlap_note(dir, branches, GIT_TIMEOUT)
    }

    #[test]
    fn the_next_line_of_a_commit_is_found() {
        assert_eq!(next_line("Did the parser.\n\nNext: the tests for it"), Some("the tests for it".to_string()));
        assert_eq!(next_line("Did the parser."), None);
        assert_eq!(next_line("Next:"), None);
    }

    #[test]
    fn a_report_says_what_git_says() {
        let none = BranchFacts { head: None, pushed: false, uncommitted: vec![], commits: vec![] };
        let branch = Branch::of("r", "Mac");
        assert!(check_line("Mac", &branch, &none).contains("there is no branch `agora/r/mac`"));
        let local =
            BranchFacts { head: Some("abc1234 Add it".into()), pushed: false, uncommitted: vec![" M a.rs".into()], commits: vec!["abc1234 Add it".into(), "def5678 Start".into()] };
        let line = check_line("Mac", &branch, &local);
        assert!(line.contains("is at abc1234 Add it and not pushed") && line.contains("; 1 changed file in that clone is not committed."));
        let note = handover_note("Mac", &branch, &local);
        assert!(note.contains("Its last commits: abc1234 Add it; def5678 Start.") && note.contains("not available to anyone else:  M a.rs."));
        let pushed = BranchFacts { head: Some("abc1234 Add it".into()), pushed: true, uncommitted: vec![], commits: vec!["abc1234 Add it".into()] };
        assert_eq!(check_line("Mac", &branch, &pushed), "Checked on Mac: `agora/r/mac` is at abc1234 Add it and pushed.");
    }

    #[test]
    fn a_branch_counts_as_pushed_only_if_git_said_so() {
        let mac = Branch::of("r", "Mac");
        let facts = |subject: &str, pushed: bool, uncommitted: &[&str]| BranchFacts {
            head: Some(format!("abc1234 {subject}")),
            pushed,
            uncommitted: uncommitted.iter().map(|f| f.to_string()).collect(),
            commits: vec![format!("abc1234 {subject}"), "def5678 Start".into()],
        };
        for subject in ["Add it", "Tested and pushed.", "x and pushed; y"] {
            for uncommitted in [&[][..], &["?? a.rs"]] {
                for pushed in [true, false] {
                    let f = facts(subject, pushed, uncommitted);
                    for line in [check_line("Mac", &mac, &f), handover_note("Mac", &mac, &f)] {
                        assert_eq!(says_pushed(&format!("Done, but not pushed.\n{line}"), &mac), pushed, "{line}");
                        // Not the line on another branch, and not one that something follows.
                        assert!(!says_pushed(&line, &Branch::of("r", "Laptop")) && !says_pushed(&format!("{line}\nMore."), &mac));
                    }
                }
            }
        }
        let none = BranchFacts { head: None, pushed: false, uncommitted: vec![], commits: vec![] };
        for report in ["", "All is done and pushed.", "`agora/r/mac` is at abc1234 Add it and pushed.", &check_line("Mac", &mac, &none)] {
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
            assert!(Command::new("mkfifo").arg(&file).status().unwrap().success());
            let (limit, started) = (Duration::from_secs(1), Instant::now());
            what(limit);
            assert!(started.elapsed() >= limit && started.elapsed() < Duration::from_secs(10), "{name}: {:?}", started.elapsed());
            std::fs::remove_file(file).unwrap();
        };
        hangs_at(&mac.local(), &mut |limit| assert_eq!(commits.look(Instant::now() + limit), None));
        hangs_at(&mac.local(), &mut |limit| assert!(branch_facts(&clone, mac, Instant::now() + limit).head.is_none()));
        hangs_at("objects/info/alternates", &mut |limit| assert!(!fetch(&clone, mac, Instant::now() + limit)));
        // The branches were fetched, and then the comparison hangs.
        hangs_at("refs/remotes/origin/HEAD", &mut |limit| {
            let note = super::overlap_note(&clone, &branches, limit);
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
        let note = origin_note(&clone, &Branch::parse("0a1b", "agora/0a1b/mac").unwrap());
        assert!(note.contains("Half the work") && note.contains("what was to come next: the second half"), "{note}");
        assert_eq!(git(&clone, &["for-each-ref", "--format=%(refname)"]).as_deref(), Some("refs/remotes/origin/agora/0a1b/mac"));
        assert!(origin_note(&clone, &Branch::of("0a1b", "Laptop")).contains("origin has no branch"));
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
        let branch = Branch::of("0a1b", peer);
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
        assert!(origin_note(&clone, &branch).contains("Half the work"));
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
