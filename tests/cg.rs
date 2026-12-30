//! Runs the built binary against two throwaway repos.

use std::fs;
use std::path::Path;
use std::process::Command;

fn cg(root: &Path, repo: &str, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_cg"))
        .args(args)
        .current_dir(root.join(repo))
        .env("CG_HOME", root.join("index"))
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8(text).unwrap())
}

#[test]
fn finds_symbols_in_one_repo_and_in_all() {
    let root = std::env::temp_dir().join(format!("cg-cli-{}", std::process::id()));
    for repo in ["shop", "blog"] {
        fs::create_dir_all(root.join(repo).join(".git")).unwrap();
    }
    fs::write(
        root.join("shop/Cart.php"),
        "<?php\nclass Cart {\n  function total() {\n    return 1;\n  }\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("blog/post.py"),
        "def publish():\n    return Cart()\n",
    )
    .unwrap();

    let (ok, out) = cg(&root, ".", &["index", "--under", "."]);
    assert!(
        ok && out.starts_with("2 repos, 2 file(s) updated, 0 failed"),
        "{out}"
    );

    assert_eq!(
        cg(&root, "shop", &["def", "Cart::total"]).1,
        "Cart.php:3-5 [method in Cart] function total() {\n"
    );
    assert!(
        cg(&root, "shop", &["def", "total", "-s"])
            .1
            .contains("    return 1;\n")
    );
    assert_eq!(
        cg(&root, "shop", &["refs", "Cart"]).1,
        "no reference for Cart\n"
    );
    assert_eq!(
        cg(&root, "shop", &["outline", "Cart.php"]).1,
        "2-6 class Cart\n3-5 method total\n"
    );

    let (_, out) = cg(&root, "shop", &["refs", "Cart", "--all"]);
    assert!(
        out.contains("blog/post.py:2 [call in publish] return Cart()"),
        "{out}"
    );

    assert!(!cg(&root, "shop", &["outline", "missing.php"]).0);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn help_lists_every_command() {
    let (ok, out) = cg(&std::env::temp_dir(), ".", &["--help"]);
    assert!(ok, "{out}");
    for name in ["def", "refs", "outline", "index", "self-update"] {
        assert!(out.contains(name), "{name}: {out}");
    }
}
