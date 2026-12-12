use std::collections::HashMap;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::Args;
use serde_json::Value;

/// Options for `lightning dev`.
#[derive(Args, Debug)]
pub struct DevArgs {
    /// Cargo package to build and run.
    #[arg(short, long)]
    package: Option<String>,

    /// Binary to build and run (required when the package has several).
    #[arg(long)]
    pub(crate) bin: Option<String>,

    /// Build in release mode.
    #[arg(long)]
    release: bool,

    /// Features to activate (comma or space separated).
    #[arg(short = 'F', long, value_delimiter = ',')]
    pub(crate) features: Vec<String>,

    /// Do not activate the `default` feature.
    #[arg(long)]
    no_default_features: bool,

    /// Path to Cargo.toml (defaults to the nearest one).
    #[arg(long, value_name = "PATH")]
    manifest_path: Option<PathBuf>,

    /// Watch only this path, relative to the project root (repeatable).
    #[arg(short, long, value_name = "PATH")]
    watch: Vec<PathBuf>,

    /// Poll interval in milliseconds.
    #[arg(long, default_value_t = 500, value_name = "MS")]
    poll: u64,

    /// Quiet period after a change before rebuilding, in milliseconds.
    #[arg(long, default_value_t = 300, value_name = "MS")]
    debounce: u64,

    /// Arguments passed to the bot after `--`.
    #[arg(last = true, value_name = "ARGS")]
    pub(crate) args: Vec<String>,
}

/// Watches the project, rebuilds it and restarts the bot on every change.
pub fn run(args: DevArgs) -> Result<()> {
    let manifest = locate_manifest(args.manifest_path.as_deref())?;
    let root = manifest
        .parent()
        .expect("a Cargo.toml always has a parent directory")
        .to_path_buf();
    let watch_paths = resolve_watch_paths(&root, &args.watch)?;
    let poll = Duration::from_millis(args.poll.max(50));
    let debounce = Duration::from_millis(args.debounce);

    println!("lightning dev");
    println!("  project   {}", display(&root));
    for path in &watch_paths {
        println!("  watching  {}", display(path));
    }
    println!();

    let mut snapshot = scan(&watch_paths).context("cannot scan the project")?;
    let mut child = start(&args, &root)?;

    loop {
        thread::sleep(poll);
        check_child(&mut child);

        let current = match scan(&watch_paths) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                eprintln!("[watch] {error}");
                continue;
            }
        };

        let Some(changed) = snapshot.first_difference(&current) else {
            snapshot = current;
            continue;
        };

        println!("[change] {}", display(&changed));

        let settled = match settle(&watch_paths, current, debounce) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                eprintln!("[watch] {error}");
                continue;
            }
        };

        stop(&mut child);
        child = start(&args, &root)?;
        snapshot = settled;
    }
}

fn start(args: &DevArgs, root: &Path) -> Result<Option<Child>> {
    let Some(executable) = build(args, root)? else {
        return Ok(None);
    };

    match spawn(args, root, &executable) {
        Ok(child) => {
            println!("[run] {} (pid {})", display(&executable), child.id());
            Ok(Some(child))
        }
        Err(error) => {
            eprintln!("[run] {error:#}");
            Ok(None)
        }
    }
}

fn build(args: &DevArgs, root: &Path) -> Result<Option<PathBuf>> {
    println!(
        "[build] cargo build{}",
        if args.release { " --release" } else { "" }
    );

    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command.current_dir(root);
    command.args(["build", "--message-format=json"]);

    if args.release {
        command.arg("--release");
    }
    if let Some(package) = &args.package {
        command.args(["--package", package.as_str()]);
    }
    if let Some(bin) = &args.bin {
        command.args(["--bin", bin.as_str()]);
    }
    if !args.features.is_empty() {
        command.arg("--features").arg(args.features.join(","));
    }
    if args.no_default_features {
        command.arg("--no-default-features");
    }

    let output = command
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()
        .context("failed to run cargo build")?;

    if !output.status.success() {
        println!("[build] failed; waiting for changes");
        return Ok(None);
    }

    let executable = parse_executable(&output.stdout, args.bin.as_deref())?;
    println!("[build] ok");

    Ok(Some(executable))
}

fn spawn(args: &DevArgs, root: &Path, executable: &Path) -> Result<Child> {
    Command::new(executable)
        .current_dir(root)
        .args(&args.args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| format!("failed to start {}", executable.display()))
}

fn stop(child: &mut Option<Child>) {
    let Some(mut process) = child.take() else {
        return;
    };

    println!("[stop] bot");
    let _ = process.kill();
    let _ = process.wait();
}

fn check_child(child: &mut Option<Child>) {
    let Some(process) = child.as_mut() else {
        return;
    };

    match process.try_wait() {
        Ok(Some(status)) => {
            println!("[exit] bot exited ({status}); waiting for changes");
            *child = None;
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("[exit] {error}");
            *child = None;
        }
    }
}

/// Hides the Windows verbatim prefix (`\\?\`) from user-facing messages.
fn display(path: &Path) -> String {
    let text = path.display().to_string();

    match text.strip_prefix(r"\\?\") {
        Some(stripped) => stripped.to_owned(),
        None => text,
    }
}

fn locate_manifest(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        let path = if path.is_dir() {
            path.join("Cargo.toml")
        } else {
            path.to_path_buf()
        };

        return path
            .canonicalize()
            .with_context(|| format!("cannot find Cargo.toml at {}", path.display()));
    }

    let mut directory = env::current_dir().context("cannot read the current directory")?;

    loop {
        let candidate = directory.join("Cargo.toml");
        if candidate.is_file() {
            return candidate
                .canonicalize()
                .with_context(|| format!("cannot resolve {}", candidate.display()));
        }

        if !directory.pop() {
            bail!("no Cargo.toml found; run inside a Cargo project or pass --manifest-path");
        }
    }
}

fn resolve_watch_paths(root: &Path, explicit: &[PathBuf]) -> Result<Vec<PathBuf>> {
    if explicit.is_empty() {
        return Ok(vec![root.to_path_buf()]);
    }

    explicit
        .iter()
        .map(|path| {
            let path = if path.is_absolute() {
                path.clone()
            } else {
                root.join(path)
            };

            path.canonicalize()
                .with_context(|| format!("cannot watch {}", path.display()))
        })
        .collect()
}

/// Cargo's JSON output names the executable for every compiled binary.
fn parse_executable(stdout: &[u8], bin: Option<&str>) -> Result<PathBuf> {
    let text = String::from_utf8_lossy(stdout);
    let mut found: Vec<(String, PathBuf)> = Vec::new();

    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };

        if value.get("reason").and_then(Value::as_str) != Some("compiler-artifact") {
            continue;
        }

        let is_bin = value
            .get("target")
            .and_then(|target| target.get("kind"))
            .and_then(Value::as_array)
            .is_some_and(|kinds| kinds.iter().any(|kind| kind.as_str() == Some("bin")));

        if !is_bin {
            continue;
        }

        let Some(executable) = value.get("executable").and_then(Value::as_str) else {
            continue;
        };

        let name = value
            .get("target")
            .and_then(|target| target.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_owned();
        let path = PathBuf::from(executable);

        if !found.iter().any(|(_, existing)| existing == &path) {
            found.push((name, path));
        }
    }

    if let Some(bin) = bin {
        return found
            .into_iter()
            .find(|(name, _)| name == bin)
            .map(|(_, path)| path)
            .with_context(|| format!("cargo did not report a binary named `{bin}`"));
    }

    match found.as_slice() {
        [] => bail!("cargo did not report a binary; is this a library-only package?"),
        [(_, path)] => Ok(path.clone()),
        binaries => {
            let names = binaries
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ");

            bail!("several binaries were built ({names}); pass --bin <name>")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    files: HashMap<PathBuf, Stamp>,
}

impl Snapshot {
    fn first_difference(&self, other: &Self) -> Option<PathBuf> {
        for (path, stamp) in &other.files {
            if self.files.get(path) != Some(stamp) {
                return Some(path.clone());
            }
        }

        for path in self.files.keys() {
            if !other.files.contains_key(path) {
                return Some(path.clone());
            }
        }

        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    modified: SystemTime,
    len: u64,
}

const IGNORED_DIRS: &[&str] = &[
    "target",
    ".git",
    ".hg",
    ".svn",
    ".idea",
    ".vscode",
    "node_modules",
];

fn scan(paths: &[PathBuf]) -> io::Result<Snapshot> {
    let mut files = HashMap::new();

    for path in paths {
        let metadata = match fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };

        if metadata.is_dir() {
            walk(path, &mut files)?;
        } else {
            insert(path, &mut files);
        }
    }

    Ok(Snapshot { files })
}

fn walk(directory: &Path, files: &mut HashMap<PathBuf, Stamp>) -> io::Result<()> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
        Err(error) => return Err(error),
    };

    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();

        if file_type.is_dir() {
            if !is_ignored_dir(&path) {
                walk(&path, files)?;
            }
        } else if file_type.is_file() && !is_ignored_file(&path) {
            insert(&path, files);
        }
    }

    Ok(())
}

fn insert(path: &Path, files: &mut HashMap<PathBuf, Stamp>) {
    let Ok(metadata) = fs::metadata(path) else {
        return;
    };
    if !metadata.is_file() {
        return;
    }

    files.insert(
        path.to_path_buf(),
        Stamp {
            modified: metadata.modified().unwrap_or(UNIX_EPOCH),
            len: metadata.len(),
        },
    );
}

fn is_ignored_dir(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| IGNORED_DIRS.contains(&name))
}

fn is_ignored_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };

    name == "Cargo.lock"
        || name == ".DS_Store"
        || name.ends_with('~')
        || name.ends_with(".swp")
        || name.ends_with(".swx")
        || name.ends_with(".tmp")
        || name.ends_with(".log")
        || name.starts_with(".#")
}

fn settle(paths: &[PathBuf], mut current: Snapshot, debounce: Duration) -> io::Result<Snapshot> {
    loop {
        thread::sleep(debounce);
        let next = scan(paths)?;

        if next == current {
            return Ok(next);
        }

        current = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact(name: &str, executable: &str) -> String {
        format!(
            r#"{{"reason":"compiler-artifact","target":{{"kind":["bin"],"name":"{name}"}},"executable":"{executable}"}}"#
        )
    }

    #[test]
    fn picks_the_only_binary() {
        let output = format!(
            "{}\n{}\n",
            r#"{"reason":"build-finished","success":true}"#,
            artifact("bot", "/tmp/bot")
        );

        let executable = parse_executable(output.as_bytes(), None).expect("one binary");
        assert_eq!(executable, PathBuf::from("/tmp/bot"));
    }

    #[test]
    fn picks_the_named_binary() {
        let output = format!(
            "{}\n{}\n",
            artifact("alpha", "/tmp/alpha"),
            artifact("beta", "/tmp/beta")
        );

        let executable = parse_executable(output.as_bytes(), Some("beta")).expect("named binary");
        assert_eq!(executable, PathBuf::from("/tmp/beta"));
    }

    #[test]
    fn rejects_ambiguous_binaries() {
        let output = format!(
            "{}\n{}\n",
            artifact("alpha", "/tmp/alpha"),
            artifact("beta", "/tmp/beta")
        );

        let error = parse_executable(output.as_bytes(), None).expect_err("ambiguous");
        assert!(error.to_string().contains("alpha, beta"));
    }

    #[test]
    fn ignores_artifacts_without_an_executable() {
        let output = r#"{"reason":"compiler-artifact","target":{"kind":["lib"],"name":"bot"},"executable":null}"#;

        let error = parse_executable(output.as_bytes(), None).expect_err("no binary");
        assert!(error.to_string().contains("did not report a binary"));
    }

    #[test]
    fn ignores_target_vcs_and_editor_files() {
        assert!(is_ignored_dir(Path::new("project/target")));
        assert!(is_ignored_dir(Path::new("project/.git")));
        assert!(!is_ignored_dir(Path::new("project/src")));

        assert!(is_ignored_file(Path::new("project/Cargo.lock")));
        assert!(is_ignored_file(Path::new("project/.DS_Store")));
        assert!(is_ignored_file(Path::new("project/src/main.rs.swp")));
        assert!(is_ignored_file(Path::new("project/bot.log")));
        assert!(!is_ignored_file(Path::new("project/src/main.rs")));
    }

    #[test]
    fn snapshot_ignores_target_and_detects_edits() {
        let directory = std::env::temp_dir().join(format!(
            "lightning-cli-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock before the epoch")
                .as_nanos()
        ));

        fs::create_dir_all(directory.join("src")).expect("create src");
        fs::create_dir_all(directory.join("target")).expect("create target");
        fs::write(directory.join("src/main.rs"), "fn main() {}\n").expect("write source");
        fs::write(directory.join("target/bot"), "binary").expect("write target");

        let first = scan(std::slice::from_ref(&directory)).expect("first scan");
        assert!(first.files.contains_key(&directory.join("src/main.rs")));
        assert!(!first.files.contains_key(&directory.join("target/bot")));

        fs::write(
            directory.join("src/main.rs"),
            "fn main() { println!(\"changed\"); }\n",
        )
        .expect("edit source");

        let second = scan(std::slice::from_ref(&directory)).expect("second scan");
        assert_eq!(
            first.first_difference(&second),
            Some(directory.join("src/main.rs"))
        );

        fs::remove_dir_all(directory).expect("clean up");
    }
}
