//! Git diffs through `apply-patch`.
//!
//! The real-output table builds each case as a temporary git repository with
//! the host's `git`, takes `git diff`, `git format-patch` and `diff -ruN`
//! output of its one change, applies each with `apply-patch` to a fresh copy
//! of the tree before it, and compares the copy byte for byte with the tree
//! after it. Host `git` and `diff` only make the diffs; they never apply them.
//!
//! The scenario tests after it are the apply-patch spec's git-diff
//! scenarios, with hand-written diffs. The sloppy table at the end holds the
//! ways models get diffs wrong.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use lakeija_agent::ApplyPatch;
use lakeija_agent::shell::{BashkitShell, CommandResult, Shell, ShellSettings};
use tempfile::TempDir;

async fn shell(project: &Path) -> BashkitShell {
    let mut settings = ShellSettings::new(project, "brief");
    settings.host_commands = vec![
        Arc::new(ApplyPatch::new("apply-patch")),
        Arc::new(ApplyPatch::new("apply_patch")),
    ];
    BashkitShell::new(settings).await.unwrap()
}

/// A tree of files: path → bytes.
type Tree = BTreeMap<String, Vec<u8>>;

fn tree(files: &[(&str, &str)]) -> Tree {
    files
        .iter()
        .map(|(path, text)| (path.to_string(), text.as_bytes().to_vec()))
        .collect()
}

fn write_tree(dir: &Path, tree: &Tree) {
    for (path, bytes) in tree {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

fn read_tree(dir: &Path) -> Tree {
    fn walk(root: &Path, dir: &Path, out: &mut Tree) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().unwrap() == ".git" {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let name = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.insert(name, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = Tree::new();
    walk(dir, dir, &mut out);
    out
}

/// Run a host tool in `dir` with no user or system git config; its stdout.
fn host(dir: &Path, program: &str, args: &[&str], ok_codes: &[i32]) -> Vec<u8> {
    let output = Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        // No background maintenance: it takes locks after commit returns.
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "maintenance.auto")
        .env("GIT_CONFIG_VALUE_0", "false")
        .env("GIT_CONFIG_KEY_1", "gc.auto")
        .env("GIT_CONFIG_VALUE_1", "0")
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .output()
        .unwrap_or_else(|e| panic!("{program}: {e}"));
    assert!(
        ok_codes.contains(&output.status.code().unwrap_or(-1)),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn git(dir: &Path, args: &[&str]) -> Vec<u8> {
    let mut all = vec![
        "-c",
        "user.name=lakeija",
        "-c",
        "user.email=lakeija@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.autocrlf=false",
    ];
    all.extend_from_slice(args);
    host(dir, "git", &all, &[0])
}

/// One change of the real-output table.
struct Case {
    name: &'static str,
    old: Tree,
    new: Tree,
    /// Files made executable in the new tree.
    executable: &'static [&'static str],
    /// Whether `diff -ruN` can show the change: it shows no empty file
    /// added or deleted, and no mode.
    plain_diff: bool,
}

fn numbered(count: usize) -> String {
    (1..=count).map(|i| format!("line {i}\n")).collect()
}

fn cases() -> Vec<Case> {
    let long = numbered(60);
    let long_new = long
        .replace("line 3\n", "line three\n")
        .replace("line 30\n", "line 30a\nline 30b\n")
        .replace("line 58\n", "");
    let ten = numbered(10);
    let filler = numbered(12);
    vec![
        Case {
            name: "several files and hunks",
            old: tree(&[("a.txt", &long), ("b.txt", "alpha\nbeta\n")]),
            new: tree(&[("a.txt", &long_new), ("b.txt", "alpha\nBETA\ngamma\n")]),
            executable: &[],
            plain_diff: true,
        },
        Case {
            name: "crlf",
            old: tree(&[("c.txt", "one\r\ntwo\r\nthree\r\n"), ("m.txt", "x\r\ny\n")]),
            new: tree(&[
                ("c.txt", "one\r\nTWO\r\n2b\r\nthree\r\n"),
                ("m.txt", "x\r\ny\nz\n"),
            ]),
            executable: &[],
            plain_diff: true,
        },
        Case {
            name: "no final newline",
            old: tree(&[
                ("n1.txt", "a\nb"),
                ("n2.txt", "a\nb\n"),
                ("n3.txt", "a"),
                ("n4.txt", "x\ny\nz\nw"),
            ]),
            new: tree(&[
                ("n1.txt", "a\nc"),
                ("n2.txt", "a\nb"),
                ("n3.txt", "a\n"),
                ("n4.txt", "X\ny\nz\nw"),
            ]),
            executable: &[],
            plain_diff: true,
        },
        Case {
            name: "files emptied and filled",
            old: tree(&[("e3.txt", "x\n"), ("e4.txt", "")]),
            new: tree(&[("e3.txt", ""), ("e4.txt", "y\n")]),
            executable: &[],
            plain_diff: true,
        },
        Case {
            name: "empty files added and deleted",
            old: tree(&[("gone", ""), ("keep.txt", "k\n")]),
            new: tree(&[("keep.txt", "k\n"), ("sub/empty", "")]),
            executable: &[],
            plain_diff: false,
        },
        Case {
            name: "add and delete",
            old: tree(&[("old.txt", "bye\nnow\n"), ("stay.txt", "s\n")]),
            new: tree(&[("stay.txt", "s\n"), ("dir/new.txt", "hello\nworld\n")]),
            executable: &[],
            plain_diff: true,
        },
        Case {
            name: "renames",
            old: tree(&[("r.txt", &ten), ("s.txt", &ten.replace("line", "item"))]),
            new: tree(&[
                ("moved/r2.txt", &ten),
                (
                    "s2.txt",
                    &ten.replace("line", "item")
                        .replace("item 5\n", "item five\n"),
                ),
            ]),
            executable: &[],
            plain_diff: true,
        },
        Case {
            name: "a mode-only change",
            old: tree(&[("run.sh", "echo hi\n"), ("x.txt", "x\n")]),
            new: tree(&[("run.sh", "echo hi\n"), ("x.txt", "y\n")]),
            executable: &["run.sh"],
            plain_diff: true,
        },
        Case {
            name: "lines that look like diff syntax",
            old: tree(&[(
                "t.txt",
                &format!(
                    "keep\n-- a\n++ b\n@@ c @@\n\\ d\n{filler}-- \n++\n\\ No newline at end of file\nend\n"
                ),
            )]),
            new: tree(&[(
                "t.txt",
                &format!(
                    "keep\n++ b2\n++ b\n@@ C @@\n\\ d\n{filler}++\n+++ added\n\\ No newline at end of file\nend\n"
                ),
            )]),
            executable: &[],
            plain_diff: true,
        },
        Case {
            name: "a space in a name",
            old: tree(&[("dir/my file.txt", "a\nb\n")]),
            new: tree(&[("dir/my file.txt", "a\nc\n")]),
            executable: &[],
            plain_diff: true,
        },
    ]
}

/// The diffs of a case: name of the variant → patch.
fn diffs_of(case: &Case, root: &Path) -> Vec<(String, Vec<u8>)> {
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    write_tree(&repo, &case.old);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "old"]);
    for path in case.old.keys() {
        fs::remove_file(repo.join(path)).unwrap();
    }
    write_tree(&repo, &case.new);
    for path in case.executable {
        fs::set_permissions(repo.join(path), fs::Permissions::from_mode(0o755)).unwrap();
    }
    git(&repo, &["add", "-A"]);
    git(
        &repo,
        &[
            "commit",
            "-q",
            "-m",
            "new",
            "-m",
            "The body of the message.",
        ],
    );

    let mut diffs = Vec::new();
    for options in [
        &[][..],
        &["-U0"],
        &["-U1"],
        &["--no-prefix"],
        &["-M"],
        &["--no-renames"],
    ] {
        let mut args = vec!["diff", "--no-color", "--no-ext-diff"];
        args.extend_from_slice(options);
        args.extend_from_slice(&["HEAD~1", "HEAD"]);
        diffs.push((format!("git {}", args.join(" ")), git(&repo, &args)));
    }
    diffs.push((
        "git format-patch -1 --stdout".into(),
        git(&repo, &["format-patch", "-1", "--stdout", "HEAD"]),
    ));
    if case.plain_diff {
        let (old, new) = (root.join("old"), root.join("new"));
        fs::create_dir(&old).unwrap();
        fs::create_dir(&new).unwrap();
        write_tree(&old, &case.old);
        write_tree(&new, &case.new);
        diffs.push((
            "diff -ruN old new".into(),
            host(root, "diff", &["-ruN", "old", "new"], &[0, 1]),
        ));
    }
    diffs
}

#[tokio::test]
async fn real_output_applies_byte_for_byte() {
    for case in cases() {
        let root = tempfile::tempdir().unwrap();
        for (variant, patch) in diffs_of(&case, root.path()) {
            let project = TempDir::new().unwrap();
            write_tree(project.path(), &case.old);
            fs::write(project.path().join("fix.diff"), &patch).unwrap();
            let mut shell = shell(project.path()).await;
            let result = shell.run("apply-patch fix.diff").await;
            let shown = String::from_utf8_lossy(&patch);
            assert_eq!(
                result.exit_code, 0,
                "{}, {variant}: {result:?}\n{shown}",
                case.name
            );
            // Real output matches exactly: no hunk is fuzzy.
            assert!(
                !result.stdout.contains("fuzzy "),
                "{}, {variant}: {result:?}",
                case.name
            );
            fs::remove_file(project.path().join("fix.diff")).unwrap();
            assert_eq!(
                read_tree(project.path()),
                case.new,
                "{}, {variant}:\n{shown}",
                case.name
            );
        }
    }
}

#[tokio::test]
async fn a_mode_only_change_is_reported() {
    let case = cases()
        .into_iter()
        .find(|case| case.name == "a mode-only change")
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let (_, patch) = diffs_of(&case, root.path()).remove(0);
    let project = TempDir::new().unwrap();
    write_tree(project.path(), &case.old);
    fs::write(project.path().join("fix.diff"), &patch).unwrap();
    let mut shell = shell(project.path()).await;
    let result = shell.run("apply-patch fix.diff").await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(
        result.stdout.contains("M run.sh (mode ignored)\n"),
        "{result:?}"
    );
    assert!(result.stdout.contains("M x.txt\n"), "{result:?}");
}

// The spec's scenarios, with hand-written diffs.

struct Fixture {
    _root: TempDir,
    project: PathBuf,
}

fn fixture(files: &[(&str, &str)]) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    fs::create_dir(&project).unwrap();
    write_tree(&project, &tree(files));
    Fixture {
        _root: root,
        project,
    }
}

impl Fixture {
    async fn apply(&self, patch: &str) -> CommandResult {
        let mut shell = shell(&self.project).await;
        shell
            .run(&format!("apply-patch <<'PATCH_END'\n{patch}PATCH_END\n"))
            .await
    }

    fn get(&self, name: &str) -> String {
        fs::read_to_string(self.project.join(name)).unwrap()
    }

    fn exists(&self, name: &str) -> bool {
        self.project.join(name).exists()
    }

    fn files(&self) -> Tree {
        read_tree(&self.project)
    }
}

// Requirement: Git diffs

#[tokio::test]
async fn the_report_lists_a_m_and_d() {
    let fx = fixture(&[("a.txt", "a\n"), ("o.txt", "o\n")]);
    let result = fx
        .apply(
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+A\n\
             diff --git a/n.txt b/n.txt\nnew file mode 100644\n--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1 @@\n+n\n\
             diff --git a/o.txt b/o.txt\ndeleted file mode 100644\n--- a/o.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-o\n",
        )
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(
        result.stdout.ends_with("M a.txt\nA n.txt\nD o.txt\n"),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_file_named_twice_is_refused() {
    let fx = fixture(&[("a.txt", "a\nb\n")]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+A\n--- a/a.txt\n+++ b/a.txt\n@@ -2 +2 @@\n-b\n+B\n")
        .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(result.stderr.contains("twice"), "{result:?}");
    assert_eq!(fx.get("a.txt"), "a\nb\n");
}

// Requirement: Paths in a git diff

#[tokio::test]
async fn diff_u_of_a_backup_file() {
    let fx = fixture(&[("x", "one\ntwo\n")]);
    let result = fx
        .apply("--- x.orig\t2024-05-01 10:00:00\n+++ x\t2024-05-01 10:01:00\n@@ -1,2 +1,2 @@\n one\n-two\n+2\n")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("x"), "one\n2\n");
    assert!(!fx.exists("x.orig"));
}

#[tokio::test]
async fn no_prefixes() {
    let fx = fixture(&[("src/a.txt", "one\ntwo\n")]);
    let result = fx
        .apply(
            "diff --git src/a.txt src/a.txt\nindex 1..2 100644\n--- src/a.txt\n+++ src/a.txt\n\
             @@ -1,2 +1,2 @@\n one\n-two\n+2\n",
        )
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("src/a.txt"), "one\n2\n");
}

#[tokio::test]
async fn diff_r_prefixes() {
    let fx = fixture(&[("d/a.txt", "a\n")]);
    let result = fx
        .apply("--- old/d/a.txt\n+++ new/d/a.txt\n@@ -1 +1 @@\n-a\n+b\n")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("d/a.txt"), "b\n");
}

// Requirement: Adds, deletes and renames in a git diff

#[tokio::test]
async fn add_and_delete() {
    let fx = fixture(&[("o.txt", "x\ny\n")]);
    let result = fx
        .apply(
            "--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,2 @@\n+a\n+b\n\
             --- a/o.txt\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-x\n-y\n",
        )
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("n.txt"), "a\nb\n");
    assert!(!fx.exists("o.txt"));
    assert!(result.stdout.contains("A n.txt"), "{result:?}");
    assert!(result.stdout.contains("D o.txt"), "{result:?}");
}

#[tokio::test]
async fn pure_rename() {
    let fx = fixture(&[("x.txt", "bytes\r\nkept")]);
    let result = fx
        .apply(
            "diff --git a/x.txt b/y.txt\nsimilarity index 100%\nrename from x.txt\nrename to y.txt\n",
        )
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(!fx.exists("x.txt"));
    assert_eq!(fx.get("y.txt"), "bytes\r\nkept");
}

#[tokio::test]
async fn empty_new_file() {
    let fx = fixture(&[]);
    let result = fx
        .apply("diff --git a/e b/e\nnew file mode 100644\nindex 0000000..e69de29\n")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("e"), "");
}

// Requirement: Modes, binaries, links and copies

#[tokio::test]
async fn mode_change_only() {
    let fx = fixture(&[("run.sh", "echo hi\n")]);
    let result = fx
        .apply("diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("run.sh"), "echo hi\n");
    assert!(
        result.stdout.contains("M run.sh (mode ignored)"),
        "{result:?}"
    );
}

#[tokio::test]
async fn unsupported_file_diffs_refuse_the_whole_patch() {
    let good = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+A\n";
    for (bad, words) in [
        (
            "diff --git a/logo.png b/logo.png\nindex 1..2 100644\nBinary files a/logo.png and b/logo.png differ\n",
            &["logo.png", "binary patches are not supported"][..],
        ),
        (
            "diff --git a/logo.png b/logo.png\nindex 1..2 100644\nGIT binary patch\nliteral 1\nIcmZ?l000310RR91\n\n",
            &["logo.png", "binary"],
        ),
        (
            "diff --git a/link b/link\nnew file mode 120000\nindex 0000000..1\n--- /dev/null\n+++ b/link\n@@ -0,0 +1 @@\n+a.txt\n\\ No newline at end of file\n",
            &["link", "symlinks cannot be made"],
        ),
        (
            "diff --git a/sub b/sub\nnew file mode 160000\nindex 0000000..1\n--- /dev/null\n+++ b/sub\n@@ -0,0 +1 @@\n+Subproject commit 1\n",
            &["sub", "submodule"],
        ),
        (
            "diff --git a/a.txt b/c.txt\nsimilarity index 100%\ncopy from a.txt\ncopy to c.txt\n",
            &["c.txt", "copies are not supported"],
        ),
    ] {
        for patch in [format!("{good}{bad}"), format!("{bad}{good}")] {
            let fx = fixture(&[("a.txt", "a\n")]);
            let result = fx.apply(&patch).await;
            assert_eq!(result.exit_code, 1, "{patch}: {result:?}");
            for word in words {
                assert!(result.stderr.contains(word), "{word}: {result:?}");
            }
            assert_eq!(fx.files(), tree(&[("a.txt", "a\n")]), "{patch}");
        }
    }
}

// Requirement: Git-diff hunk lines

#[tokio::test]
async fn bare_hunk_headers() {
    for header in ["@@", "@@ @@"] {
        let fx = fixture(&[("a.txt", "one\ntwo\nthree\n")]);
        let result = fx
            .apply(&format!(
                "--- a/a.txt\n+++ b/a.txt\n{header}\n one\n-two\n+2\n three\n"
            ))
            .await;
        assert_eq!(result.exit_code, 0, "{header}: {result:?}");
        assert_eq!(fx.get("a.txt"), "one\n2\nthree\n");
    }
}

#[tokio::test]
async fn an_empty_line_is_empty_context() {
    let fx = fixture(&[("a.txt", "one\n\ntwo\n")]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n one\n\n-two\n+2\n")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("a.txt"), "one\n\n2\n");
}

#[tokio::test]
async fn no_newline_at_end_of_file() {
    let fx = fixture(&[("a.txt", "a\nb")]);
    let result = fx
        .apply(
            "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n\
             +c\n\\ No newline at end of file\n",
        )
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("a.txt"), "a\nc");
}

#[tokio::test]
async fn adding_the_final_newline() {
    let fx = fixture(&[("a.txt", "a")]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n\\ No newline at end of file\n+a\n")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("a.txt"), "a\n");
}

// Requirement: Hunk counts are used only when they add up

#[tokio::test]
async fn wrong_counts() {
    let fx = fixture(&[("a.txt", "one\ntwo\nthree\n"), ("b.txt", "b\n")]);
    let result = fx
        .apply(
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,9 @@\n one\n-two\n+2\n three\n\
             diff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n@@ -1,4 +1,1 @@\n-b\n+B\n",
        )
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("a.txt"), "one\n2\nthree\n");
    assert_eq!(fx.get("b.txt"), "B\n");
}

#[tokio::test]
async fn a_line_without_a_prefix_inside_a_hunk() {
    let fx = fixture(&[("a.txt", "one\ntwo\nthree\n")]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -1,4 +1,4 @@\n one\ntwo\n-three\n+3\n")
        .await;
    assert_eq!(result.exit_code, 2, "{result:?}");
    assert!(result.stderr.contains("patch line 6"), "{result:?}");
    assert!(result.stderr.contains("`-three`"), "{result:?}");
    assert!(result.stderr.contains("` `, `-` or `+`"), "{result:?}");
    assert_eq!(fx.get("a.txt"), "one\ntwo\nthree\n");
}

// Requirement: Text around a git diff

#[tokio::test]
async fn prose_and_a_fence_around_the_diff() {
    let fx = fixture(&[("a.txt", "one\ntwo\n")]);
    let result = fx
        .apply(
            "Here is the fix:\n\n```diff\ndiff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n\
             @@ -1,2 +1,2 @@\n one\n-two\n+2\n```\n\nThat changes two to 2.\n",
        )
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("a.txt"), "one\n2\n");
}

#[tokio::test]
async fn format_patch_headers_and_trailer() {
    let fx = fixture(&[("a.txt", "one\ntwo\n")]);
    let result = fx
        .apply(
            "From 0123456789abcdef Mon Sep 17 00:00:00 2001\nFrom: A <a@example.invalid>\n\
             Date: Mon, 1 Jan 2024 00:00:00 +0000\nSubject: [PATCH] Change two\n\n\
             The body.\n---\n a.txt | 2 +-\n 1 file changed, 1 insertion(+), 1 deletion(-)\n\n\
             diff --git a/a.txt b/a.txt\nindex 1..2 100644\n--- a/a.txt\n+++ b/a.txt\n\
             @@ -1,2 +1,2 @@\n one\n-two\n+2\n-- \n2.43.0\n\n",
        )
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("a.txt"), "one\n2\n");
}

#[tokio::test]
async fn hunk_without_a_file() {
    let fx = fixture(&[("a", "a\n")]);
    let result = fx.apply("@@ -1 +1 @@\n-a\n+b\n").await;
    assert_eq!(result.exit_code, 2, "{result:?}");
    assert!(
        result.stderr.contains("`--- a/<path>` and `+++ b/<path>`"),
        "{result:?}"
    );
    assert_eq!(fx.get("a"), "a\n");
}

// Requirement: Git-diff hunks are found by their content

#[tokio::test]
async fn wrong_line_numbers() {
    let file = numbered(30);
    let fx = fixture(&[("a.txt", &file)]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -40,3 +40,3 @@\n line 12\n-line 13\n+line XIII\n line 14\n")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("a.txt"), file.replace("line 13\n", "line XIII\n"));
}

#[tokio::test]
async fn several_places_fit() {
    let mut file = String::new();
    for i in 1..=60 {
        if i == 5 || i == 50 {
            file.push_str("fn x() {\n    body\n}\n");
        } else if !(6..=7).contains(&i) && !(51..=52).contains(&i) {
            file.push_str(&format!("other {i}\n"));
        }
    }
    let fx = fixture(&[("a.txt", &file)]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -48,3 +48,3 @@\n fn x() {\n-    body\n+    BODY\n }\n")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    let text = fx.get("a.txt");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!((lines[5], lines[50]), ("    body", "    BODY"));
}

#[tokio::test]
async fn a_failed_hunk_names_its_header() {
    let fx = fixture(&[("src/lib.rs", "let x = 1;\n")]);
    let result = fx
        .apply("--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-let y = 2;\n+let y = 3;\n")
        .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    for word in ["src/lib.rs", "hunk 1 of 1", "`@@ -1 +1 @@`", "let y = 2;"] {
        assert!(result.stderr.contains(word), "{word}: {result:?}");
    }
    assert!(
        result.stderr.trim_end().ends_with("Nothing was changed."),
        "{result:?}"
    );
}

// Requirement: Hunks without numbers or context, and their order

#[tokio::test]
async fn hunks_out_of_order() {
    let file = numbered(40);
    let fx = fixture(&[("a.txt", &file)]);
    let result = fx
        .apply(
            "--- a/a.txt\n+++ b/a.txt\n@@ -29,3 +29,3 @@\n line 29\n-line 30\n+line thirty\n line 31\n\
             @@ -2,3 +2,3 @@\n line 2\n-line 3\n+line three\n line 4\n",
        )
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(
        fx.get("a.txt"),
        file.replace("line 30\n", "line thirty\n")
            .replace("line 3\n", "line three\n")
    );
}

#[tokio::test]
async fn overlapping_hunks() {
    let file = numbered(10);
    let fx = fixture(&[("a.txt", &file), ("b.txt", "b\n")]);
    let result = fx
        .apply(
            "--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-b\n+B\n\
             --- a/a.txt\n+++ b/a.txt\n@@ -4,2 +4,2 @@\n line 4\n-line 5\n+five\n\
             @@ -5,2 +5,2 @@\n-line 5\n+FIVE\n line 6\n",
        )
        .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(result.stderr.contains("a.txt"), "{result:?}");
    assert!(result.stderr.contains("hunks 1 and 2"), "{result:?}");
    assert_eq!(fx.files(), tree(&[("a.txt", &file), ("b.txt", "b\n")]));
}

#[tokio::test]
async fn insertion_without_context() {
    let fx = fixture(&[("a.txt", "a\nb\n")]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -1,0 +2 @@\n+x\n")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("a.txt"), "a\nx\nb\n");
}

#[tokio::test]
async fn insertion_past_the_end() {
    let fx = fixture(&[("a.txt", "a\nb\n")]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -5,0 +6 @@\n+x\n")
        .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert_eq!(fx.get("a.txt"), "a\nb\n");
}

// Requirement: One context line off

#[tokio::test]
async fn a_context_line_too_many() {
    let fx = fixture(&[("a.txt", "a\nb\nc\n")]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -1,4 +1,4 @@\n a\n invented\n-b\n+B\n c\n")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("a.txt"), "a\nB\nc\n");
    // Requirement: Tolerated differences are reported
    assert!(result.stdout.contains("M a.txt\n"), "{result:?}");
    let fuzzy: Vec<&str> = result
        .stdout
        .lines()
        .filter(|line| line.starts_with("fuzzy "))
        .collect();
    assert_eq!(fuzzy.len(), 1, "{result:?}");
    assert!(
        fuzzy[0].starts_with("fuzzy a.txt hunk 1 of 1: "),
        "{result:?}"
    );
    assert!(fuzzy[0].contains("`invented`"), "{result:?}");
    assert!(fuzzy[0].contains("line 1"), "{result:?}");
}

#[tokio::test]
async fn a_context_line_missing() {
    let fx = fixture(&[("a.txt", "a\n\nb\nc\n")]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(fx.get("a.txt"), "a\n\nB\nc\n");
    assert!(
        result
            .stdout
            .contains("fuzzy a.txt hunk 1 of 1: line 2 of the file"),
        "{result:?}"
    );
}

#[tokio::test]
async fn ambiguous_fuzz_fails() {
    let file = "a\nb\nc\n--\na\nb\nc\n";
    let fx = fixture(&[("a.txt", file)]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -1,4 +1,4 @@\n a\n invented\n-b\n+B\n c\n")
        .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(result.stderr.contains("more than one place"), "{result:?}");
    assert_eq!(fx.get("a.txt"), file);
}

#[tokio::test]
async fn a_removed_line_is_never_fuzzed() {
    let fx = fixture(&[("a.txt", "a\nc\n")]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n")
        .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert_eq!(fx.get("a.txt"), "a\nc\n");
}

// Requirement: The closest place is shown

#[tokio::test]
async fn the_closest_place_is_shown() {
    let fx = fixture(&[("a.txt", "one\nTWO\nthree\n")]);
    let result = fx
        .apply("--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,2 @@\n one\n-two\n three\n")
        .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    for words in [
        "a.txt: hunk 1 of 1 (`@@ -1,3 +1,2 @@`)",
        "  one\n  two\n  three\n",
        "lines 1-3",
        "  1 | one\n> 2 | TWO\n  3 | three\n",
        "`TWO`, where the hunk expects `two`",
    ] {
        assert!(result.stderr.contains(words), "{words}: {result:?}");
    }
    assert!(
        result.stderr.trim_end().ends_with("Nothing was changed."),
        "{result:?}"
    );
    assert_eq!(fx.get("a.txt"), "one\nTWO\nthree\n");
}

#[tokio::test]
async fn a_long_hunk_gives_a_short_error() {
    let file = numbered(100);
    let fx = fixture(&[("a.txt", &file)]);
    let mut patch = String::from("--- a/a.txt\n+++ b/a.txt\n@@ -11,60 +11,61 @@\n");
    for i in 11..=70 {
        if i == 40 {
            patch.push_str(" line forty\n");
        } else {
            patch.push_str(&format!(" line {i}\n"));
        }
    }
    patch.push_str("+added\n");
    let result = fx.apply(&patch).await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    let lines = result.stderr.lines().count();
    assert!(lines <= 40, "{lines} lines: {}", result.stderr);
    assert!(result.stderr.contains("> 40 | line 40"), "{result:?}");
    assert!(
        result
            .stderr
            .contains("where the hunk expects `line forty`"),
        "{result:?}"
    );
    assert_eq!(fx.get("a.txt"), file);
}

// The sloppy table: the ways models get diffs wrong.

/// What a row of the sloppy table should give.
enum Outcome {
    /// Exit 0, and these files.
    Applies(&'static [(&'static str, &'static str)]),
    /// Exit 0, these files, and a `fuzzy` line in the report.
    Fuzzy(&'static [(&'static str, &'static str)]),
    /// This exit code, these words on stderr, and no file changed.
    Fails(i32, &'static [&'static str]),
}

#[tokio::test]
async fn the_sloppy_table() {
    const FILE: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n";
    const NINE: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nNINE\nten\n";
    const THREE: &str = "one\ntwo\nTHREE\nfour\nfive\nsix\nseven\neight\nnine\nten\n";
    const BOTH: &str = "one\ntwo\nTHREE\nfour\nfive\nsix\nseven\neight\nNINE\nten\n";
    const NINE_HUNK: &str = " eight\n-nine\n+NINE\n ten\n";
    let rows: Vec<(&str, String, Outcome)> = vec![
        (
            "wrong numbers",
            format!("--- a/a.txt\n+++ b/a.txt\n@@ -40,3 +41,3 @@\n{NINE_HUNK}"),
            Outcome::Applies(&[("a.txt", NINE)]),
        ),
        (
            "wrong counts",
            format!("--- a/a.txt\n+++ b/a.txt\n@@ -8,7 +8,2 @@\n{NINE_HUNK}"),
            Outcome::Applies(&[("a.txt", NINE)]),
        ),
        (
            "bare @@",
            format!("--- a/a.txt\n+++ b/a.txt\n@@\n{NINE_HUNK}"),
            Outcome::Applies(&[("a.txt", NINE)]),
        ),
        (
            "no diff --git",
            format!("--- a/a.txt\n+++ b/a.txt\n@@ -8,3 +8,3 @@\n{NINE_HUNK}"),
            Outcome::Applies(&[("a.txt", NINE)]),
        ),
        (
            "no a/ b/",
            format!("diff --git a.txt a.txt\n--- a.txt\n+++ a.txt\n@@ -8,3 +8,3 @@\n{NINE_HUNK}"),
            Outcome::Applies(&[("a.txt", NINE)]),
        ),
        (
            "trailing spaces stripped",
            "--- a/t.txt\n+++ b/t.txt\n@@ -1,3 +1,3 @@\n fn a() {\n-    1\n+    2\n }\n".into(),
            Outcome::Applies(&[("t.txt", "fn a() {  \n    2\n}  \n")]),
        ),
        (
            "an empty line as context",
            "--- a/e.txt\n+++ b/e.txt\n@@ -1,3 +1,3 @@\n x\n\n-y\n+Y\n".into(),
            Outcome::Applies(&[("e.txt", "x\n\nY\n")]),
        ),
        (
            "an invented context line",
            "--- a/a.txt\n+++ b/a.txt\n@@ -8,4 +8,4 @@\n eight\n-nine\n+NINE\n nine and a half\n ten\n".into(),
            Outcome::Fuzzy(&[("a.txt", NINE)]),
        ),
        (
            "a missing context line",
            "--- a/a.txt\n+++ b/a.txt\n@@ -7,3 +7,3 @@\n seven\n-nine\n+NINE\n ten\n".into(),
            Outcome::Fuzzy(&[("a.txt", NINE)]),
        ),
        (
            "hunks out of order",
            format!(
                "--- a/a.txt\n+++ b/a.txt\n@@ -8,3 +8,3 @@\n{NINE_HUNK}\
                 @@ -2,3 +2,3 @@\n two\n-three\n+THREE\n four\n"
            ),
            Outcome::Applies(&[("a.txt", BOTH)]),
        ),
        (
            "prose and a fence around",
            "Here is the change:\n\n```diff\n--- a/a.txt\n+++ b/a.txt\n@@ -2,3 +2,3 @@\n\
             \x20two\n-three\n+THREE\n four\n```\n\nIt capitalises three.\n"
                .into(),
            Outcome::Applies(&[("a.txt", THREE)]),
        ),
        (
            "a trailing `-- `",
            format!("--- a/a.txt\n+++ b/a.txt\n@@\n{NINE_HUNK}-- \n"),
            Outcome::Applies(&[("a.txt", NINE)]),
        ),
        (
            "a stray unprefixed line",
            "--- a/a.txt\n+++ b/a.txt\n@@ -8,4 +8,4 @@\n eight\nnine\n-nine\n+NINE\n ten\n".into(),
            Outcome::Fails(2, &["patch line 6", "`-nine` follows `nine`", "` `, `-` or `+`"]),
        ),
        (
            "a changed line that is not there",
            "--- a/a.txt\n+++ b/a.txt\n@@ -8,3 +8,3 @@\n eight\n-NINE?\n+NINE\n ten\n".into(),
            Outcome::Fails(1, &["a.txt: hunk 1 of 1", ">  9 | nine", "Nothing was changed."]),
        ),
        (
            "fuzz fitting two places",
            "--- a/r.txt\n+++ b/r.txt\n@@ -1,4 +1,4 @@\n x\n made up\n-y\n+Y\n z\n".into(),
            Outcome::Fails(1, &["more than one place", "Nothing was changed."]),
        ),
    ];
    let start: &[(&str, &str)] = &[
        ("a.txt", FILE),
        ("t.txt", "fn a() {  \n    1\n}  \n"),
        ("e.txt", "x\n\ny\n"),
        ("r.txt", "x\ny\nz\n-\nx\ny\nz\n"),
    ];
    for (name, patch, outcome) in rows {
        let fx = fixture(start);
        let result = fx.apply(&patch).await;
        let mut expected = tree(start);
        match outcome {
            Outcome::Applies(files) | Outcome::Fuzzy(files) => {
                assert_eq!(result.exit_code, 0, "{name}: {result:?}");
                let fuzzy = result.stdout.contains("\nfuzzy ");
                assert_eq!(
                    fuzzy,
                    matches!(outcome, Outcome::Fuzzy(_)),
                    "{name}: {result:?}"
                );
                expected.extend(tree(files));
            }
            Outcome::Fails(code, words) => {
                assert_eq!(result.exit_code, code, "{name}: {result:?}");
                for word in words {
                    assert!(result.stderr.contains(word), "{name}, {word}: {result:?}");
                }
            }
        }
        assert_eq!(fx.files(), expected, "{name}");
    }
}
