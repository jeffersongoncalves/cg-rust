//! cg: code index for thousands of repos with zero idle cost.
//!
//! No daemon, no server: each command opens one small SQLite file per repo, re-parses only the
//! files whose size or mtime changed, answers and exits.

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use clap::{Parser, Subcommand};
use ignore::WalkBuilder;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, params};
use tree_sitter_tags::{TagsConfiguration, TagsContext};

type Res<T> = Result<T, Box<dyn Error>>;

/// Bump when the schema or the queries change: every index is then rebuilt on its next use.
const VERSION: i64 = 1;
const MAX_FILE: u64 = 1 << 20; // bigger files are bundles or data, not code
const SKIP_DIRS: [&str; 4] = ["vendor", "node_modules", "target", ".git"];

#[derive(Parser)]
#[command(
    name = "cg",
    version,
    about = "Code index for many repos: definitions, references and outlines. No daemon."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Where a symbol is defined (`name` or `Class::member`)
    Def {
        name: String,
        /// Search every indexed repo, without refreshing them
        #[arg(short, long)]
        all: bool,
        /// Print the source of each definition
        #[arg(short, long)]
        source: bool,
        #[arg(short, long, default_value_t = 30)]
        limit: usize,
    },
    /// Where a name is used, and inside which symbol. Matches by name, not by type
    Refs {
        name: String,
        /// Search every indexed repo, without refreshing them
        #[arg(short, long)]
        all: bool,
        #[arg(short, long, default_value_t = 50)]
        limit: usize,
    },
    /// Symbols defined in a file
    Outline { file: PathBuf },
    /// Index the current repo, or every repo below DIR (up to 3 levels) with --under
    Index {
        #[arg(long, value_name = "DIR")]
        under: Option<PathBuf>,
    },
    /// Update cg to the latest version
    SelfUpdate {
        /// Only check for updates without installing
        #[arg(long)]
        check: bool,
    },
}

fn main() {
    if let Err(e) = run(Cli::parse().cmd) {
        eprintln!("cg: {e}");
        std::process::exit(1);
    }
}

fn run(cmd: Cmd) -> Res<()> {
    match cmd {
        Cmd::Def {
            name,
            all,
            source,
            limit,
        } => search(&name, all, true, source, limit),
        Cmd::Refs { name, all, limit } => search(&name, all, false, false, limit),
        Cmd::Outline { file } => {
            let file = clean(&fs::canonicalize(&file)?);
            let root = repo_root(file.parent().ok_or("no parent directory")?);
            let mut db = open(&db_path(&root)?)?;
            refresh(&mut db, &root)?;
            let rel = slashes(file.strip_prefix(&root)?);
            let mut st = db.prepare(
                "SELECT t.line, t.last, t.kind, t.name FROM tag t JOIN file f ON f.id = t.file
                 WHERE f.path = ? AND t.def ORDER BY t.line, t.last DESC",
            )?;
            let mut rows = st.query([rel])?;
            while let Some(r) = rows.next()? {
                println!(
                    "{}-{} {} {}",
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?
                );
            }
            Ok(())
        }
        Cmd::Index { under: None } => {
            let root = repo_root(&clean(&std::env::current_dir()?));
            let mut db = open(&db_path(&root)?)?;
            println!(
                "{} file(s) updated in {}",
                refresh(&mut db, &root)?,
                root.display()
            );
            Ok(())
        }
        Cmd::Index { under: Some(dir) } => index_under(&clean(&fs::canonicalize(dir)?)),
        Cmd::SelfUpdate { check } => self_update(check),
    }
}

// ---------------------------------------------------------------- locations

/// Drops the `\\?\` prefix canonicalize adds on Windows.
fn clean(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
}

fn slashes(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Nearest ancestor with a `.git` (a directory, or a file in worktrees), else `dir` itself.
fn repo_root(dir: &Path) -> PathBuf {
    dir.ancestors()
        .find(|d| d.join(".git").exists())
        .unwrap_or(dir)
        .to_path_buf()
}

fn data_dir() -> Res<PathBuf> {
    let base = std::env::var_os("CG_HOME").map(PathBuf::from).or_else(|| {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        local
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))
            .map(|d| d.join("cg"))
    });
    let dir = base.ok_or("set CG_HOME")?;
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn db_path(root: &Path) -> Res<PathBuf> {
    let key = slashes(root);
    let mut h = DefaultHasher::new();
    (if cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    })
    .hash(&mut h);
    Ok(data_dir()?.join(format!("{:016x}.db", h.finish())))
}

// ---------------------------------------------------------------- index

fn open(path: &Path) -> Res<Connection> {
    let mut db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(60))?;
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? != VERSION {
        db.execute_batch("PRAGMA journal_mode = WAL")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Another process may have created it while we waited for the lock.
        if tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? != VERSION {
            tx.execute_batch(&format!(
                "DROP TABLE IF EXISTS tag; DROP TABLE IF EXISTS file; DROP TABLE IF EXISTS meta;
                 CREATE TABLE meta(root TEXT NOT NULL);
                 CREATE TABLE file(id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, mtime INTEGER NOT NULL, size INTEGER NOT NULL);
                 CREATE TABLE tag(file INTEGER NOT NULL, name TEXT NOT NULL COLLATE NOCASE, kind TEXT NOT NULL,
                                  def INTEGER NOT NULL, line INTEGER NOT NULL, last INTEGER NOT NULL);
                 CREATE INDEX tag_name ON tag(name, def);
                 CREATE INDEX tag_file ON tag(file, def);
                 PRAGMA user_version = {VERSION};"
            ))?;
        }
        tx.commit()?;
    }
    db.execute_batch("PRAGMA synchronous = NORMAL")?;
    Ok(db)
}

fn lang_of(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?;
    if name.ends_with(".blade.php") || name.ends_with(".min.js") {
        return None;
    }
    Some(match path.extension()?.to_str()? {
        "php" => "php",
        "js" | "jsx" | "mjs" | "cjs" => "js",
        "ts" | "mts" | "cts" => "ts",
        "tsx" => "tsx",
        "rs" => "rs",
        "go" => "go",
        "py" => "py",
        _ => return None,
    })
}

fn config(lang: &str) -> Res<TagsConfiguration> {
    // The TypeScript query only covers what TypeScript adds to JavaScript.
    let ts = || {
        format!(
            "{}\n{}",
            tree_sitter_javascript::TAGS_QUERY,
            tree_sitter_typescript::TAGS_QUERY
        )
    };
    let (language, query) = match lang {
        "php" => (
            tree_sitter_php::LANGUAGE_PHP.into(),
            include_str!("php.scm").to_string(),
        ),
        "js" => (
            tree_sitter_javascript::LANGUAGE.into(),
            tree_sitter_javascript::TAGS_QUERY.to_string(),
        ),
        "ts" => (tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(), ts()),
        "tsx" => (tree_sitter_typescript::LANGUAGE_TSX.into(), ts()),
        "rs" => (
            tree_sitter_rust::LANGUAGE.into(),
            tree_sitter_rust::TAGS_QUERY.to_string(),
        ),
        "go" => (
            tree_sitter_go::LANGUAGE.into(),
            tree_sitter_go::TAGS_QUERY.to_string(),
        ),
        _ => (
            tree_sitter_python::LANGUAGE.into(),
            tree_sitter_python::TAGS_QUERY.to_string(),
        ),
    };
    TagsConfiguration::new(language, &query, "").map_err(|e| format!("{lang} query: {e}").into())
}

type Stamp = (i64, i64); // mtime in ns, size

fn on_disk(root: &Path) -> HashMap<String, Stamp> {
    let walk = WalkBuilder::new(root)
        .filter_entry(|e| {
            // A nested repo has its own index.
            e.depth() == 0
                || !e.file_type().is_some_and(|t| t.is_dir())
                || !(SKIP_DIRS.iter().any(|d| e.file_name() == *d)
                    || e.path().join(".git").exists())
        })
        .build();
    walk.flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()) && lang_of(e.path()).is_some())
        .filter_map(|e| {
            let m = e.metadata().ok().filter(|m| m.len() <= MAX_FILE)?;
            let mtime = m
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_nanos() as i64;
            Some((
                slashes(e.path().strip_prefix(root).ok()?),
                (mtime, m.len() as i64),
            ))
        })
        .collect()
}

fn known(db: &Connection) -> Res<HashMap<String, Stamp>> {
    let mut st = db.prepare("SELECT path, mtime, size FROM file")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Brings the index in line with the files on disk. Returns how many files changed.
fn refresh(db: &mut Connection, root: &Path) -> Res<usize> {
    let disk = on_disk(root);
    if known(db)? == disk
        && db.query_row("SELECT count(*) FROM meta", [], |r| r.get::<_, i64>(0))? == 1
    {
        return Ok(0);
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let old = known(&tx)?; // again, now under the lock: another session may have just done the work
    let mut changed = 0;
    for path in old.keys().filter(|p| !disk.contains_key(*p)) {
        forget(&tx, path)?;
        changed += 1;
    }
    // ponytail: one thread on purpose, so a first index never takes over the machine.
    let mut ctx = TagsContext::new();
    let mut configs = HashMap::new();
    for (path, stamp) in disk.iter().filter(|(p, s)| old.get(*p) != Some(*s)) {
        let Ok(src) = fs::read(root.join(path)) else {
            continue;
        };
        let lang = lang_of(Path::new(path)).ok_or("unsupported file")?;
        if !configs.contains_key(lang) {
            configs.insert(lang, config(lang)?);
        }
        forget(&tx, path)?;
        tx.prepare_cached("INSERT INTO file(path, mtime, size) VALUES (?, ?, ?)")?
            .execute(params![path, stamp.0, stamp.1])?;
        add_tags(&tx, tx.last_insert_rowid(), &mut ctx, &configs[lang], &src)?;
        changed += 1;
    }
    tx.execute("DELETE FROM meta", [])?;
    tx.execute("INSERT INTO meta VALUES (?)", [slashes(root)])?;
    tx.commit()?;
    Ok(changed)
}

fn forget(tx: &Transaction, path: &str) -> Res<()> {
    tx.prepare_cached("DELETE FROM tag WHERE file = (SELECT id FROM file WHERE path = ?)")?
        .execute([path])?;
    tx.prepare_cached("DELETE FROM file WHERE path = ?")?
        .execute([path])?;
    Ok(())
}

fn add_tags(
    tx: &Transaction,
    file: i64,
    ctx: &mut TagsContext,
    cfg: &TagsConfiguration,
    src: &[u8],
) -> Res<()> {
    let newlines: Vec<usize> = src
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .map(|(i, _)| i)
        .collect();
    let line_at = |byte: usize| newlines.partition_point(|n| *n < byte) as i64 + 1;
    let mut insert = tx.prepare_cached("INSERT INTO tag VALUES (?, ?, ?, ?, ?, ?)")?;
    let mut seen = HashSet::new();
    for tag in ctx.generate_tags(cfg, src, None)?.0 {
        let tag = tag?;
        let name = String::from_utf8_lossy(&src[tag.name_range.clone()]);
        let kind = cfg.syntax_type_name(tag.syntax_type_id);
        let line = line_at(tag.name_range.start);
        let last = line_at(tag.range.end.saturating_sub(1));
        if seen.insert((name.to_string(), line, tag.is_definition)) {
            insert.execute(params![file, name, kind, tag.is_definition, line, last])?;
        }
    }
    Ok(())
}

fn index_under(dir: &Path) -> Res<()> {
    fn find(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
        if dir.join(".git").is_dir() {
            out.push(dir.to_path_buf()); // a .git file is a worktree: indexed when first used
        }
        if depth == 0 {
            return;
        }
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir())
                && !SKIP_DIRS.iter().any(|d| e.file_name() == *d)
            {
                find(&e.path(), depth - 1, out);
            }
        }
    }
    let mut repos = Vec::new();
    find(dir, 3, &mut repos);
    let (start, mut files, mut failed) = (Instant::now(), 0, 0);
    for root in &repos {
        match open(&db_path(root)?).and_then(|mut db| refresh(&mut db, root)) {
            Ok(n) => files += n,
            Err(e) => {
                failed += 1;
                eprintln!("cg: {}: {e}", root.display());
            }
        }
    }
    println!(
        "{} repos, {files} file(s) updated, {failed} failed, {:.1}s",
        repos.len(),
        start.elapsed().as_secs_f32()
    );
    Ok(())
}

// ---------------------------------------------------------------- search

struct Hit {
    name: String,
    path: String,
    line: usize,
    last: usize,
    kind: String,
    inside: Option<String>,
}

/// `inside` is the innermost class, function... around the hit.
fn hits(db: &Connection, name: &str, def: bool) -> Res<Vec<Hit>> {
    let mut st = db.prepare(
        "SELECT t.name, f.path, t.line, t.last, t.kind,
                (SELECT o.name FROM tag o WHERE o.file = t.file AND o.def AND o.rowid <> t.rowid
                    AND o.line <= t.line AND o.last >= t.last AND o.last > o.line
                 ORDER BY o.last - o.line LIMIT 1)
         FROM tag t JOIN file f ON f.id = t.file WHERE t.name = ? AND t.def = ? ORDER BY f.path, t.line",
    )?;
    let rows = st.query_map(params![name, def], |r| {
        Ok(Hit {
            name: r.get(0)?,
            path: r.get(1)?,
            line: r.get::<_, u32>(2)? as usize,
            last: r.get::<_, u32>(3)? as usize,
            kind: r.get(4)?,
            inside: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// `App\Foo::bar` -> (Some("Foo"), "bar"); `App\Foo` -> (None, "Foo")
fn split_name(q: &str) -> (Option<&str>, &str) {
    let short = |s: &str| s.rfind('\\').map_or(0, |i| i + 1);
    match q.rsplit_once("::") {
        Some((class, member)) => (Some(&class[short(class)..]), member.trim_start_matches('$')),
        None => (None, q[short(q)..].trim_start_matches('$')),
    }
}

/// Lower comes first: `User` must not be buried under every `user()` method.
fn rank(h: &Hit, name: &str) -> (bool, bool) {
    let is_type = matches!(h.kind.as_str(), "class" | "interface" | "trait" | "enum");
    (h.name != name, !is_type)
}

fn search(query: &str, all: bool, def: bool, source: bool, limit: usize) -> Res<()> {
    let (class, name) = split_name(query);
    let mut found: Vec<(PathBuf, Hit)> = Vec::new();
    if all {
        for e in fs::read_dir(data_dir()?)?
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "db"))
        {
            let one = || -> Res<(PathBuf, Vec<Hit>)> {
                let db = Connection::open_with_flags(e.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
                let root: String = db.query_row("SELECT root FROM meta", [], |r| r.get(0))?;
                Ok((PathBuf::from(root), hits(&db, name, def)?))
            };
            // An index still being built has no meta row yet; a deleted worktree has no root.
            if let Ok((root, list)) = one()
                && root.exists()
            {
                found.extend(list.into_iter().map(|h| (root.clone(), h)));
            }
        }
    } else {
        let root = repo_root(&clean(&std::env::current_dir()?));
        let mut db = open(&db_path(&root)?)?;
        refresh(&mut db, &root)?;
        found.extend(hits(&db, name, def)?.into_iter().map(|h| (root.clone(), h)));
    }
    if let Some(class) = class.filter(|_| def) {
        found.retain(|(_, h)| {
            h.inside
                .as_deref()
                .is_some_and(|i| i.eq_ignore_ascii_case(class))
        });
    }
    if def {
        found.sort_by_key(|(_, h)| rank(h, name)); // stable: keeps path order inside each rank
    }
    if found.is_empty() {
        println!(
            "no {} for {query}",
            if def { "definition" } else { "reference" }
        );
    }
    for (root, h) in found.iter().take(limit) {
        let path = if all {
            slashes(&root.join(&h.path))
        } else {
            h.path.clone()
        };
        let text = fs::read(root.join(&h.path)).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        let inside = h
            .inside
            .as_ref()
            .map(|i| format!(" in {i}"))
            .unwrap_or_default();
        let span = if def {
            format!("{}-{}", h.line, h.last)
        } else {
            h.line.to_string()
        };
        let mut lines = text.lines().skip(h.line - 1);
        if source {
            println!("{path}:{span} [{}{inside}]", h.kind);
            lines
                .take(h.last + 1 - h.line)
                .for_each(|l| println!("{l}"));
        } else {
            let line: String = lines
                .next()
                .unwrap_or("")
                .trim()
                .chars()
                .take(160)
                .collect();
            println!("{path}:{span} [{}{inside}] {line}", h.kind);
        }
    }
    if found.len() > limit {
        println!("... {} more (raise --limit)", found.len() - limit);
    }
    Ok(())
}

// ---------------------------------------------------------------- self-update

fn self_update(check: bool) -> Res<()> {
    let current = env!("CARGO_PKG_VERSION");
    println!("Current version: {current}");
    let releases = self_update::backends::github::Update::configure()
        .repo_owner("jeffersongoncalves")
        .repo_name("cg-rust")
        .bin_name("cg")
        .current_version(current)
        .build()
        .and_then(|u| u.get_latest_release())
        .map_err(|e| format!("failed to fetch latest release from GitHub: {e}"))?;
    let release = releases
        .latest()
        .ok_or("invalid release data from GitHub")?;
    let latest = release.version().trim_start_matches('v');
    if !self_update::version::bump_is_greater(current, latest)? {
        println!("You are already using the latest version.");
        return Ok(());
    }
    println!("A new version is available: {latest}");
    if check {
        return Ok(());
    }

    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    let name = format!("cg-rust-{latest}-{}.{ext}", self_update::get_target());
    let asset = release
        .assets()
        .iter()
        .find(|a| a.name() == name)
        .ok_or_else(|| format!("release asset {name} not found in the latest release"))?;
    let tmp = std::env::temp_dir().join(format!("cg_{}", std::process::id()));
    fs::create_dir_all(&tmp)?;
    let replaced = (|| -> Res<()> {
        println!("Downloading update...");
        let archive = tmp.join(&name);
        self_update::Download::from_url(asset.download_url())
            .request_header("Accept", "application/octet-stream")
            .download_to(&mut fs::File::create(&archive)?)
            .map_err(|e| format!("failed to download the update: {e}"))?;
        let bin = format!("cg{}", std::env::consts::EXE_SUFFIX);
        self_update::Extract::from_source(&archive)
            .extract_file(&tmp, &bin)
            .map_err(|e| format!("failed to extract the update: {e}"))?;
        self_replace::self_replace(tmp.join(&bin))
            .map_err(|e| format!("failed to replace the binary: {e}").into())
    })();
    let _ = fs::remove_dir_all(&tmp);
    replaced?;
    println!("Successfully updated to {latest}.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(db: &Connection, name: &str, def: bool) -> Vec<(String, usize, String, Option<String>)> {
        hits(db, name, def)
            .unwrap()
            .into_iter()
            .map(|h| (h.path, h.line, h.kind, h.inside))
            .collect()
    }

    #[test]
    fn index_follows_the_files() {
        let root = std::env::temp_dir().join(format!("cg-test-{}", std::process::id()));
        fs::create_dir_all(root.join("vendor")).unwrap();
        let write = |f: &str, s: &str| fs::write(root.join(f), s).unwrap();
        write(
            "a.php",
            "<?php\nnamespace App;\nclass Foo extends Base {\n  public function bar(Dep $d) {\n    return new Baz();\n  }\n}\n",
        );
        write(
            "b.php",
            "<?php\nuse App\\Foo;\n(new Foo)->bar(helper());\n\\App\\Foo::make();\nclass_exists(Foo::class);\n",
        );
        write("vendor/c.php", "<?php class Foo {}");
        let mut db = open(&root.join("i.db")).unwrap();

        assert_eq!(refresh(&mut db, &root).unwrap(), 2); // vendor skipped
        assert_eq!(refresh(&mut db, &root).unwrap(), 0);
        assert_eq!(
            at(&db, "foo", true),
            [("a.php".into(), 3, "class".into(), None)]
        );
        assert_eq!(
            at(&db, "bar", true),
            [("a.php".into(), 4, "method".into(), Some("Foo".into()))]
        );
        assert_eq!(
            at(&db, "Baz", false),
            [("a.php".into(), 5, "new".into(), Some("bar".into()))]
        );
        for (name, line) in [
            ("Base", 3),
            ("Dep", 4),
            ("bar", 3),
            ("helper", 3),
            ("make", 4),
        ] {
            assert_eq!(
                at(&db, name, false).iter().map(|h| h.1).collect::<Vec<_>>(),
                [line],
                "{name}"
            );
        }
        assert_eq!(
            at(&db, "Foo", false)
                .iter()
                .map(|h| h.1)
                .collect::<Vec<_>>(),
            [2, 3, 4, 5]
        );

        write(
            "c.php",
            "<?php\nclass A { function user() {} }\nenum T { case User; }\nclass User {}\n",
        );
        refresh(&mut db, &root).unwrap();
        let mut users = hits(&db, "User", true).unwrap();
        users.sort_by_key(|h| rank(h, "User"));
        assert_eq!(
            users.iter().map(|h| h.kind.as_str()).collect::<Vec<_>>(),
            ["class", "case", "method"]
        );

        write("a.php", "<?php\nclass Renamed {}\n");
        fs::remove_file(root.join("b.php")).unwrap();
        assert_eq!(refresh(&mut db, &root).unwrap(), 2);
        assert!(at(&db, "Foo", true).is_empty() && at(&db, "Foo", false).is_empty());
        assert_eq!(at(&db, "Renamed", true).len(), 1);
        drop(db);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn every_language_query_compiles() {
        for lang in ["php", "js", "ts", "tsx", "rs", "go", "py"] {
            config(lang).unwrap();
        }
    }

    #[test]
    fn names() {
        assert_eq!(split_name("App\\Foo::bar"), (Some("Foo"), "bar"));
        assert_eq!(split_name("App\\Foo"), (None, "Foo"));
        assert_eq!(split_name("Foo::$x"), (Some("Foo"), "x"));
    }
}
