![cg-rust](banners/cg-rust.png)

# cg-rust

Find where a symbol is defined and used, in one repo or in every repo on your machine. One native `cg` binary with no daemon, server or container: each command opens a small SQLite file, re-reads only the files that changed, answers and exits.

```console
> cg def User
app/Models/User.php:12-48 [class] class User extends Authenticatable
app/Models/Post.php:20-23 [method in Post] public function user(): BelongsTo
```

## Install

**Scoop**

```console
scoop bucket add cg-rust https://github.com/jeffersongoncalves/cg-rust
scoop install cg-rust
```

**Cargo**

```console
cargo install --git https://github.com/jeffersongoncalves/cg-rust
```

**Download**: grab the archive for your machine from [Releases](https://github.com/jeffersongoncalves/cg-rust/releases) and put `cg` in a folder on your `PATH`. There are builds for Windows, Linux (static musl) and macOS, on x86_64 and ARM.

To have Claude Code use it, install the [claude-code-cg](https://github.com/jeffersongoncalves/claude-code-cg) plugin.

## Usage

| Command | |
|---|---|
| `cg def Name` | Definitions, as `file:start-end`. Also takes `Class::member`. `-s` prints the source |
| `cg refs Name` | Uses, with the function or class around each one |
| `cg outline FILE` | Symbols defined in a file |
| `cg index` | Update the index of the current repo. Optional: the commands above do it themselves |
| `cg index --under DIR` | Index every Git repo below `DIR`, up to 3 levels deep |
| `cg self-update` | Replace `cg` with the latest release (`--check` only reports) |

`def` and `refs` also take `--all`, to search every indexed repo, and `--limit N`. `--all` reads each index as it was last saved, without refreshing it.

If you installed with Scoop, update through it instead of `self-update`, so it keeps track of the version.

## What is indexed

PHP, JavaScript, TypeScript, Rust, Go and Python, parsed with [tree-sitter](https://tree-sitter.github.io). Skipped: whatever `.gitignore` excludes, `vendor`, `node_modules`, `target`, Blade templates, `*.min.js` and files over 1 MB.

References match by name, not by type: `cg refs save` finds every `->save()`, whatever the class.

Indexes live in `%LOCALAPPDATA%\cg` on Windows and `~/.cache/cg` elsewhere, one file per repo. Set `CG_HOME` to move them. They are a cache, so deleting the folder is safe.

## Performance

Measured on one Windows 11 laptop:

| | |
|---|---|
| `def` or `refs` in a repo with 3,843 indexed files | 0.2 s, 10 MB of RAM |
| First index of that repo | 7.5 s, 27 MB of RAM |
| First index of 1,367 repos (159,644 files) | 8 min 51 s on one thread, 811 MB on disk |
| `--all` over those 1,367 repos | 1.7 to 3.3 s |
| Idle | nothing running |

## Development

```console
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

Releases: bump `version` in `Cargo.toml`, commit, then push a tag with the same version. The workflow builds every target, publishes the release and updates the Scoop manifest.

## License

MIT. See [LICENSE.md](LICENSE.md).
