//! git-guard: stands before git, and looks for settings and hooks of the repository that would start a program.
//!
//! A coding agent in a sandbox writes the repository it works on. git starts programs that a repository names
//! (core.fsmonitor, filters, hooks, ext:: remotes...), so a `git status` outside the sandbox would run what the agent
//! chose. Installed as /usr/bin/git and /usr/lib/git-core/git, which hooks and aliases start (install.sh), it reads these settings, which runs nothing, then becomes the real git.
//! What is neither known to be harmless nor approved is written down (mode `report`) or stops git (mode `enforce`).
//! Called as `git-guard`, it is the operator's command: see USAGE.
//!
//! Not covered: a process that changes the settings between the check and git's own reading; what an approved hook
//! runs in turn, git aside; git commands under a name of their own (git-upload-pack); the hooks of another local repository that one pushes to; programs with a git library of their own.
use std::collections::BTreeSet;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, BufRead, IsTerminal, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{exit, Command, Stdio};

const USAGE: &str = "usage: git-guard check [DIR]                    what DIR's repository would start and is not approved; exit 1 if anything
       git-guard approve [--everywhere] [DIR]   approve it, in a terminal; --everywhere: these settings in any repository
       git-guard report                         what git calls found so far, one line each: repository, setting, value, command
       git-guard mode                           report or enforce (/etc/git-guard.conf)";
const HOOKS: &[&str] = &["applypatch-msg", "pre-applypatch", "post-applypatch", "pre-commit", "pre-merge-commit", "prepare-commit-msg",
    "commit-msg", "post-commit", "pre-rebase", "post-checkout", "post-merge", "pre-push", "pre-receive", "update", "proc-receive",
    "post-receive", "post-update", "reference-transaction", "push-to-checkout", "pre-auto-gc", "post-rewrite", "sendemail-validate",
    "fsmonitor-watchman", "post-index-change"];
/// Variables that tell git which repository it is in: a submodule is asked without them.
const PLACE: &[&str] = &["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_PREFIX", "GIT_OBJECT_DIRECTORY"];

/// Process and repository of the last check, for the git that git starts: `PID DIR`.
const CHECKED: &str = "GIT_GUARD_CHECKED";

// Tests build with other places.
fn real() -> &'static str { option_env!("GIT_GUARD_REAL").unwrap_or("/usr/bin/git.distrib") }
fn conf() -> &'static str { option_env!("GIT_GUARD_CONF").unwrap_or("/etc/git-guard.conf") }

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Finding { repo: String, key: String, value: String }

fn one_line(s: &str) -> String { s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "\\r").replace('\x1b', "\\e") }
impl Finding { fn line(&self) -> String { format!("{}\t{}\t{}", one_line(&self.repo), one_line(&self.key), one_line(&self.value)) } }

fn home() -> Option<PathBuf> { env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from) }
fn approvals() -> Option<PathBuf> { home().map(|h| h.join(".config/git-guard/approved")) }

/// Whether git takes `url` as the address of a server or path, not as `helper::address`.
fn plain_url(url: &str) -> bool {
    match url.find("::") {
        Some(i) => !url[..i].chars().all(|c| c.is_ascii_alphanumeric() || "+-._".contains(c)),
        None => true,
    }
}

/// Whether this setting starts no program, whatever the repository. Everything not known here is reported.
fn harmless(key: &str, value: &str, git_dir: &Path) -> bool {
    let (Some(a), Some(b)) = (key.find('.'), key.rfind('.')) else { return false };
    let (section, var) = (&key[..a], &key[b + 1..]);
    let sub = if a < b { Some(&key[a + 1..b]) } else { None };
    let boolean = matches!(value.to_ascii_lowercase().as_str(), "true" | "false" | "yes" | "no" | "on" | "off" | "0" | "1" | "");
    if ["hook", "command", "program", "cmd", "helper", "editor", "pager", "driver", "askpass", "external"].iter().any(|w| var.contains(w)) {
        return false;
    }
    match (section, sub) {
        ("core", None) => match var {
            "fsmonitor" => boolean,
            // checkout writes there: only the repository's own directory, or one that the configuration names
            "worktree" => fs::canonicalize(git_dir.join(value)).is_ok_and(|dir| {
                let own = git_dir.ancestors().filter(|p| p.file_name() == Some(OsStr::new(".git"))).last().and_then(Path::parent);
                own.is_some_and(|p| dir.starts_with(p)) || configured("worktree").iter().any(|d| dir.starts_with(d))
            }),
            _ => ["repositoryformatversion", "bare", "logallrefupdates", "filemode", "ignorecase", "precomposeunicode", "symlinks", "autocrlf",
                  "eol", "safecrlf", "quotepath", "excludesfile", "attributesfile", "sparsecheckout", "sparsecheckoutcone", "sharedrepository",
                  "compression", "loosecompression", "bigfilethreshold", "abbrev", "commentchar", "untrackedcache", "preloadindex", "longpaths",
                  "whitespace", "commitgraph", "multipackindex", "hidedotfiles", "protecthfs", "protectntfs", "trustctime", "checkstat", "fsync"].contains(&var),
        },
        ("remote", Some(_)) => match var {
            "url" | "pushurl" => plain_url(value),
            _ => ["fetch", "push", "tagopt", "prune", "prunetags", "mirror", "gh-resolved", "promisor", "partialclonefilter", "glab-resolved",
                  "skipdefaultupdate", "skipfetchall", "followremotehead"].contains(&var),
        },
        ("remote", None) => var == "pushdefault" && plain_url(value),
        ("branch", Some(_)) => match var {
            "remote" | "pushremote" => plain_url(value),
            _ => ["merge", "rebase", "description"].contains(&var) || ["vscode-", "github-", "gk-"].iter().any(|p| var.starts_with(p)),
        },
        ("submodule", Some(_)) => match var {
            "url" => plain_url(value),
            "update" => !value.starts_with('!'),
            _ => ["active", "branch", "ignore", "fetchrecursesubmodules"].contains(&var),
        },
        ("diff", Some(_)) => ["cachetextconv", "xfuncname", "funcname", "binary", "algorithm", "wordregex"].contains(&var),
        ("credential", Some(_)) => var == "username",
        ("lfs", _) => ["repositoryformatversion", "access", "locksverify", "url"].contains(&var),
        ("http", None) => ["postbuffer", "version", "lowspeedlimit", "lowspeedtime"].contains(&var),
        ("gpg", None) => var == "format",
        ("color" | "include" | "includeif", _) => true,
        ("user" | "author" | "committer" | "commit" | "tag" | "status" | "push" | "pull" | "fetch" | "rebase" | "init" | "advice" | "column" | "log"
            | "index" | "pack" | "gc" | "receive" | "transfer" | "maintenance" | "feature" | "rerere" | "merge" | "diff" | "apply" | "blame"
            | "grep" | "submodule" | "extensions" | "branch" | "travis" | "stash" | "checkout" | "worktree", None) => true,
        _ => configured("section").iter().any(|s| s == Path::new(section)),
    }
}

/// The values of the lines `WORD value` in the configuration, which only root writes; `~/` is the home.
fn configured(word: &str) -> Vec<PathBuf> {
    fs::read_to_string(conf()).unwrap_or_default().lines().filter_map(|l| l.trim().strip_prefix(word)?.strip_prefix(' ')).map(|v| {
        let v = v.trim();
        match (v.strip_prefix("~/"), home()) { (Some(rest), Some(h)) => h.join(rest), _ => PathBuf::from(v) }
    }).filter(|v| !v.as_os_str().is_empty()).collect()
}

/// The options before git's command, which choose the repository, and the command.
fn split(args: &[OsString]) -> (Vec<OsString>, Option<&OsString>) {
    let mut before = Vec::new();
    let mut i = 0;
    while i < args.len() && args[i].as_bytes().starts_with(b"-") {
        before.push(args[i].clone());
        if ["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--config-env", "--attr-source", "--super-prefix"].iter().any(|o| args[i] == *o) {
            i += 1;
            if let Some(v) = args.get(i) { before.push(v.clone()); }
        }
        i += 1;
    }
    (before, args.get(i))
}

fn git(before: &[OsString], args: &[&str], inner: bool) -> Command {
    let mut c = Command::new(real());
    c.args(before).args(["--no-pager", "-c", "core.fsmonitor=false"]).args(args);
    c.stdin(Stdio::null()).stderr(Stdio::null()).stdout(Stdio::piped());
    if inner { for v in PLACE { c.env_remove(v); } }
    c
}

fn text(b: &[u8]) -> String { String::from_utf8_lossy(b).into_owned() }

/// Whether the real git, checked in this repository, is the parent. It can be cloning submodules at the same time, so one that
/// cannot be read yet is no reason to stop. The variable alone proves nothing: an editor or a shell started by git inherits it.
fn started_by_git(common: &Path) -> bool {
    let parent = std::os::unix::process::parent_id();
    let mut mark = OsString::from(format!("{parent} "));
    mark.push(common);
    env::var_os(CHECKED).is_some_and(|v| v == mark)
        && fs::read_link(format!("/proc/{parent}/exe")).is_ok_and(|exe| fs::canonicalize(real()).is_ok_and(|r| r == exe))
}

/// Add what this repository, and those in it that git enters, would start. Err: could not look.
/// `cloning`: skip those in it that cannot be read, see started_by_git.
fn look(before: &[OsString], inner: bool, cloning: bool, seen: &mut BTreeSet<PathBuf>, out: &mut BTreeSet<Finding>) -> Result<(), String> {
    let fail = |e: io::Error| format!("{}: {e}", real());
    // at the same time: this is in front of every git command
    let settings = git(before, &["config", "--null", "--list", "--show-scope", "--includes"], inner).spawn().map_err(fail)?;
    let place = git(before, &["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir", "--git-path", "hooks"], inner).output().map_err(fail)?;
    let settings = settings.wait_with_output().map_err(fail)?;
    if !place.status.success() { // no repository here
        return if inner && !cloning && before[0] != "-C" { Err(format!("cannot open {}", before[0].to_string_lossy())) } else { Ok(()) };
    }
    let place = text(&place.stdout);
    let mut lines = place.lines().map(PathBuf::from);
    let (Some(git_dir), Some(common), Some(hooks)) = (lines.next(), lines.next(), lines.next()) else { return Err("rev-parse".into()) };
    if !seen.insert(git_dir.clone()) { return Ok(()); }
    if !settings.status.success() {
        if inner && cloning { return Ok(()); }
        return Err(format!("cannot read the settings of {}", common.display()));
    }
    let cloning = if inner { cloning } else {
        let cloning = started_by_git(&common);
        let mut mark = OsString::from(format!("{} ", std::process::id())); // this process becomes git
        mark.push(&common);
        env::set_var(CHECKED, mark);
        cloning
    };
    let repo = common.to_string_lossy().into_owned();
    let mut fields = settings.stdout.split(|b| *b == 0);
    while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
        if scope != b"local" && scope != b"worktree" { continue; }
        let entry = text(entry);
        let (key, value) = entry.split_once('\n').unwrap_or((&entry, ""));
        if !harmless(key, value, &git_dir) { out.insert(Finding { repo: repo.clone(), key: key.into(), value: value.into() }); }
    }
    for name in HOOKS {
        let file = hooks.join(name);
        if fs::metadata(&file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) {
            let sum = Command::new("/usr/bin/sha256sum").arg("--").arg(&file).stdin(Stdio::null()).stderr(Stdio::null()).output().map_err(fail)?;
            let sum = text(&sum.stdout).trim_start_matches('\\').split(' ').next().unwrap_or("").to_string();
            out.insert(Finding { repo: repo.clone(), key: format!("hook {name}"), value: format!("sha256:{sum}") });
        }
    }
    // git status, diff, fetch... enter submodules, with the settings that these have
    let index = env::var_os("GIT_INDEX_FILE").filter(|_| !inner).map(PathBuf::from).unwrap_or(git_dir.join("index"));
    let gitlink = |f: &Path| fs::read(f).is_ok_and(|b| b.windows(4).any(|w| w == [0, 0, 0xE0, 0]));
    let shared = || fs::read_dir(&git_dir).is_ok_and(|d| d.flatten().any(|e| e.file_name().as_bytes().starts_with(b"sharedindex.") && gitlink(&e.path())));
    if gitlink(&index) || shared() {
        let top = git(before, &["rev-parse", "--path-format=absolute", "--show-toplevel"], inner).output().map_err(fail)?;
        let top = PathBuf::from(OsStr::from_bytes(top.stdout.strip_suffix(b"\n").unwrap_or(&top.stdout)));
        if !top.as_os_str().is_empty() {
            let at = [OsString::from("-C"), top.clone().into()];
            for e in git(&at, &["ls-files", "-s", "-z"], true).output().map_err(fail)?.stdout.split(|b| *b == 0).filter(|e| e.starts_with(b"160000 ")) {
                let Some(tab) = e.iter().position(|b| *b == b'\t') else { continue };
                let sub = top.join(OsStr::from_bytes(&e[tab + 1..]));
                if fs::symlink_metadata(sub.join(".git")).is_ok() { look(&["-C".into(), sub.into()], true, cloning, seen, out)?; }
            }
        }
    }
    modules(&common.join("modules"), 6, cloning, seen, out)
}

/// The repositories of submodules, also those that are not checked out now.
fn modules(dir: &Path, depth: u8, cloning: bool, seen: &mut BTreeSet<PathBuf>, out: &mut BTreeSet<Finding>) -> Result<(), String> {
    let Ok(list) = fs::read_dir(dir) else { return Ok(()) };
    for e in list.flatten().filter(|e| e.path().is_dir()) {
        if e.path().join("config").is_file() && e.path().join("HEAD").exists() {
            let mut at = OsString::from("--git-dir=");
            at.push(e.path());
            // its work tree can be gone; git fetch enters it like this
            look(&[at, "--work-tree=.".into()], true, cloning, seen, out)?;
        } else if depth > 0 {
            modules(&e.path(), depth - 1, cloning, seen, out)?;
        }
    }
    Ok(())
}

fn unapproved(found: BTreeSet<Finding>) -> Vec<Finding> {
    if found.is_empty() { return Vec::new(); }
    let known = approvals().and_then(|p| fs::read_to_string(p).ok()).unwrap_or_default();
    let known: BTreeSet<&str> = known.lines().collect();
    found.into_iter().filter(|f| {
        !known.contains(f.line().as_str()) && !known.contains(Finding { repo: "*".into(), ..f.clone() }.line().as_str())
    }).collect()
}

/// One file per finding, so that a prompt that calls git every second writes once.
fn write_down(found: &[Finding], command: &str) {
    let Some(dir) = home().map(|h| h.join(".local/state/git-guard/findings")) else { return };
    let parent = fs::read_to_string(format!("/proc/{}/comm", std::os::unix::process::parent_id())).unwrap_or_default();
    for f in found {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        f.hash(&mut h);
        let path = dir.join(format!("{:016x}", h.finish()));
        if path.exists() || fs::create_dir_all(&dir).is_err() { continue; }
        let _ = fs::write(path, format!("{}\tgit {}\tfrom {}\n", f.line(), one_line(command), one_line(parent.trim())));
    }
}
impl Hash for Finding { fn hash<H: Hasher>(&self, h: &mut H) { self.line().hash(h) } }

fn enforcing() -> bool { fs::read_to_string(conf()).is_ok_and(|t| t.lines().any(|l| l.trim() == "enforce")) }

fn become_git(name: &OsStr, args: &[OsString]) -> ! {
    let e = Command::new(real()).arg0(name).args(args).exec();
    eprintln!("git-guard: {}: {e}", real());
    exit(127)
}

fn as_git(name: &OsStr, args: &[OsString]) -> ! {
    let (before, command) = split(args);
    // to look at and repair the settings; `git config --edit` starts an editor, which they can name
    let config = command.is_some_and(|c| c == "config") && !args.iter().any(|a| a == "-e" || a == "--edit" || a == "edit");
    let nothing = command.is_none() || command.is_some_and(|c| c == "version");
    // in a sandbox that closes the operator's settings, a program gains nothing by being started: this check is for outside
    let confined = approvals().is_some_and(|p| fs::File::open(p).is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied));
    if name != "git" || config || nothing || confined || env::var_os("GIT_GUARD").is_some_and(|v| v == "off") { become_git(name, args) }
    let mut found = BTreeSet::new();
    let looked = look(&before, false, false, &mut BTreeSet::new(), &mut found);
    let left = unapproved(found);
    let command = command.map(|c| c.to_string_lossy().into_owned()).unwrap_or_default();
    if left.is_empty() && looked.is_ok() { become_git(name, args) }
    write_down(&left, &command);
    if enforcing() {
        eprintln!("git-guard: git did not start: this repository names programs that nobody approved");
        for f in &left { eprintln!("  {}: {} = {}", one_line(&f.repo), one_line(&f.key), one_line(&f.value)); }
        if let Err(e) = looked { eprintln!("  not everything could be checked: {e}"); }
        eprintln!("To approve them, in a terminal: git-guard approve DIR");
        exit(128)
    }
    become_git(name, args)
}

fn as_guard(args: &[String]) -> i32 {
    let usage = || { eprintln!("{USAGE}"); 2 };
    let everywhere = args.iter().any(|a| a == "--everywhere");
    let rest: Vec<&String> = args.iter().filter(|a| *a != "--everywhere").collect();
    let Some(verb) = rest.first() else { return usage() };
    if rest.len() > 2 || rest[1..].iter().any(|a| a.starts_with('-')) || (everywhere && *verb != "approve") { return usage(); }
    let left = || {
        let mut found = BTreeSet::new();
        let dir = rest.get(1).map(|d| d.as_str()).unwrap_or(".");
        if !Path::new(dir).is_dir() { eprintln!("git-guard: {dir}: no such directory"); exit(2) }
        if let Err(e) = look(&["-C".into(), dir.into()], true, false, &mut BTreeSet::new(), &mut found) { eprintln!("git-guard: {e}"); exit(3) }
        unapproved(found)
    };
    match verb.as_str() {
        "-h" | "--help" => { println!("{USAGE}"); 0 }
        "mode" if rest.len() == 1 => { println!("{}", if enforcing() { "enforce" } else { "report" }); 0 }
        "report" if rest.len() == 1 => {
            let dir = home().map(|h| h.join(".local/state/git-guard/findings")).unwrap_or_default();
            let mut all: Vec<String> = fs::read_dir(dir).map(|d| d.flatten().filter_map(|e| fs::read_to_string(e.path()).ok()).collect()).unwrap_or_default();
            all.sort();
            print!("{}", all.concat());
            0
        }
        "check" => { let l = left(); for f in &l { println!("{}", f.line()); } i32::from(!l.is_empty()) }
        "approve" => {
            let l = left();
            if l.is_empty() { return 0; }
            if !io::stdin().is_terminal() { eprintln!("git-guard: approve: a human answers in a terminal"); return 2; }
            println!("git will start these programs{}:", if everywhere { ", in any repository" } else { "" });
            for f in &l { println!("  {}: {} = {}", one_line(&f.repo), one_line(&f.key), one_line(&f.value)); }
            print!("Approve? Type yes: ");
            let _ = io::stdout().flush();
            let mut answer = String::new();
            let _ = io::stdin().lock().read_line(&mut answer);
            if answer.trim() != "yes" { return 1; }
            let Some(file) = approvals() else { return 3 };
            let done = fs::create_dir_all(file.parent().unwrap()).and_then(|()| fs::OpenOptions::new().create(true).append(true).open(&file)).and_then(|mut o| {
                o.write_all(l.iter().map(|f| if everywhere { Finding { repo: "*".into(), ..f.clone() }.line() } else { f.line() } + "\n").collect::<String>().as_bytes())
            });
            if let Err(e) = done { eprintln!("git-guard: {}: {e}", file.display()); return 3; }
            0
        }
        _ => usage(),
    }
}

fn main() {
    let mut args = env::args_os();
    let me = args.next().unwrap_or_default();
    let name = Path::new(&me).file_name().unwrap_or(OsStr::new("git")).to_owned();
    let args: Vec<OsString> = args.collect();
    if name == "git-guard" { exit(as_guard(&args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>())) }
    as_git(&name, &args)
}
