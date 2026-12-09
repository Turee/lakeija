//! The `apply-patch` spec, scenario by scenario, through the real bashkit
//! shell over temporary projects, with patches as heredocs the way a model
//! writes them.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lakeija_agent::ApplyPatch;
use lakeija_agent::shell::{BashkitShell, CommandResult, Shell, ShellSettings};
use tempfile::TempDir;

struct Fixture {
    _root: TempDir,
    project: PathBuf,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    fs::create_dir(&project).unwrap();
    Fixture {
        _root: root,
        project,
    }
}

async fn shell(project: &Path) -> BashkitShell {
    let mut settings = ShellSettings::new(project, "brief");
    settings.host_commands = vec![
        Arc::new(ApplyPatch::new("apply-patch")),
        Arc::new(ApplyPatch::new("apply_patch")),
    ];
    BashkitShell::new(settings).await.unwrap()
}

/// Run `patch` through `apply-patch` on stdin as a quoted heredoc.
async fn apply(shell: &mut BashkitShell, patch: &str) -> CommandResult {
    shell
        .run(&format!("apply-patch <<'EOF'\n{patch}EOF\n"))
        .await
}

fn put(project: &Path, name: &str, content: &str) {
    let path = project.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn get(project: &Path, name: &str) -> String {
    fs::read_to_string(project.join(name)).unwrap()
}

// Requirement: apply-patch takes one patch

#[tokio::test]
async fn the_patch_as_an_argument() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell
        .run("P='*** Begin Patch\n*** Add File: x.txt\n+hi\n*** End Patch'\napply_patch \"$P\"")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "x.txt"), "hi\n");
}

#[tokio::test]
async fn both_names_work_on_stdin() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell
        .run("apply_patch <<'EOF'\n*** Begin Patch\n*** Add File: y.txt\n+yo\n*** End Patch\nEOF")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "y.txt"), "yo\n");
}

#[tokio::test]
async fn bashkits_patch_is_untouched() {
    let fx = fixture();
    put(&fx.project, "a.txt", "one\ntwo\n");
    let mut shell = shell(&fx.project).await;
    let result = shell
        .run(
            "patch -p1 <<'EOF'\n--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+three\nEOF",
        )
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "one\nthree\n");
}

// Requirement: The patch envelope

#[tokio::test]
async fn add_a_file() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Add File: src/new.txt\n+hello\n+world\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "src/new.txt"), "hello\nworld\n");
    assert!(result.stdout.contains("A src/new.txt"), "{result:?}");
}

#[tokio::test]
async fn delete_a_file() {
    let fx = fixture();
    put(&fx.project, "old.txt", "bye\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Delete File: old.txt\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(!fx.project.join("old.txt").exists());
    assert!(result.stdout.contains("D old.txt"), "{result:?}");
}

#[tokio::test]
async fn move_and_update_a_file() {
    let fx = fixture();
    put(&fx.project, "a.txt", "one\ntwo\nthree\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n*** Move to: b/a.txt\n@@\n one\n-two\n+2\n three\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(!fx.project.join("a.txt").exists());
    assert_eq!(get(&fx.project, "b/a.txt"), "one\n2\nthree\n");
    assert!(result.stdout.contains("M b/a.txt"), "{result:?}");
}

#[tokio::test]
async fn missing_end_patch_is_tolerated() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = apply(&mut shell, "*** Begin Patch\n*** Add File: z.txt\n+z\n").await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "z.txt"), "z\n");
}

// Requirement: Update hunks

#[tokio::test]
async fn update_a_file_with_context() {
    let fx = fixture();
    put(&fx.project, "lib.rs", "fn a() {\n    1\n}\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: lib.rs\n@@ fn a() {\n-    1\n+    2\n }\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "lib.rs"), "fn a() {\n    2\n}\n");
    assert!(result.stdout.contains("M lib.rs"), "{result:?}");
}

#[tokio::test]
async fn an_empty_hunk_line_is_empty_context() {
    let fx = fixture();
    put(&fx.project, "a.txt", "one\n\ntwo\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n one\n\n-two\n+2\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "one\n\n2\n");
}

#[tokio::test]
async fn the_anchor_narrows_where_a_hunk_lands() {
    let fx = fixture();
    put(
        &fx.project,
        "a.txt",
        "fn a() {\n    x\n}\nfn b() {\n    x\n}\n",
    );
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@ fn b() {\n-    x\n+    y\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(
        get(&fx.project, "a.txt"),
        "fn a() {\n    x\n}\nfn b() {\n    y\n}\n"
    );
}

#[tokio::test]
async fn several_hunks_apply_in_order() {
    let fx = fixture();
    put(&fx.project, "a.txt", "1\n2\n3\n4\n5\n6\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n-2\n+two\n@@\n-5\n+five\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "1\ntwo\n3\n4\nfive\n6\n");
}

#[tokio::test]
async fn end_of_file_anchors_a_hunk_at_the_end() {
    let fx = fixture();
    put(&fx.project, "a.txt", "x\nmid\nx\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n-x\n+last\n*** End of File\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "x\nmid\nlast\n");
}

// Requirement: Hunks match by content, forgiving whitespace

#[tokio::test]
async fn trailing_whitespace_in_the_file() {
    let fx = fixture();
    put(&fx.project, "a.txt", "let x = 1;  \nnext\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n-let x = 1;\n+let x = 2;\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "let x = 2;\nnext\n");
}

#[tokio::test]
async fn indentation_is_forgiven_as_a_last_resort() {
    let fx = fixture();
    put(&fx.project, "a.txt", "\t\tfoo();\nbar();\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n-foo();\n+baz();\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "baz();\nbar();\n");
}

// Requirement: Line endings are kept

#[tokio::test]
async fn crlf_files_keep_crlf() {
    let fx = fixture();
    put(&fx.project, "a.txt", "one\r\ntwo\r\nthree\r\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n one\n-two\n+2a\n+2b\n three\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "one\r\n2a\r\n2b\r\nthree\r\n");
}

#[tokio::test]
async fn no_final_newline_is_kept() {
    let fx = fixture();
    put(&fx.project, "a.txt", "first\nlast");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n-first\n+1st\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "1st\nlast");
}

// Requirement: All or nothing

#[tokio::test]
async fn a_failing_hunk_leaves_every_file_untouched() {
    let fx = fixture();
    put(&fx.project, "a.txt", "a1\na2\n");
    put(&fx.project, "b.txt", "b1\nb2\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Add File: new.txt\n+n\n*** Update File: a.txt\n@@\n-a1\n+A1\n*** Update File: b.txt\n@@\n-nope\n+B\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(!fx.project.join("new.txt").exists());
    assert_eq!(get(&fx.project, "a.txt"), "a1\na2\n");
    assert_eq!(get(&fx.project, "b.txt"), "b1\nb2\n");
}

#[tokio::test]
async fn adding_over_an_existing_file() {
    let fx = fixture();
    put(&fx.project, "a.txt", "keep\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Add File: a.txt\n+new\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(result.stderr.starts_with("apply-patch: "), "{result:?}");
    assert!(result.stderr.contains("a.txt already exists"), "{result:?}");
    assert!(result.stderr.contains("*** Update File"), "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "keep\n");
}

#[tokio::test]
async fn updating_a_missing_file() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: nope.txt\n@@\n-a\n+b\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(result.stderr.contains("nope.txt"), "{result:?}");
}

#[tokio::test]
async fn naming_a_file_twice_is_refused() {
    let fx = fixture();
    put(&fx.project, "a.txt", "a\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n-a\n+b\n*** Delete File: a.txt\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(result.stderr.contains("twice"), "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "a\n");
}

#[tokio::test]
async fn a_write_refused_late_is_rolled_back() {
    let fx = fixture();
    fs::create_dir_all(fx.project.join(".git")).unwrap();
    fs::write(fx.project.join(".git").join("config"), "[core]\n").unwrap();
    put(&fx.project, "a.txt", "before\n");
    std::os::unix::fs::symlink(".git", fx.project.join("gl")).unwrap();
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n-before\n+after\n*** Add File: gl/hooks-x\n+x\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "before\n");
    assert!(!fx.project.join(".git").join("hooks-x").exists());
}

// Requirement: Errors a model can act on

#[tokio::test]
async fn a_hunk_that_does_not_match() {
    let fx = fixture();
    put(&fx.project, "src/lib.rs", "let x = 1;\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-let y = 2;\n+let y = 3;\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(result.stderr.starts_with("apply-patch: "), "{result:?}");
    assert!(result.stderr.contains("src/lib.rs"), "{result:?}");
    assert!(result.stderr.contains("hunk 1 of 1"), "{result:?}");
    assert!(result.stderr.contains("let y = 2;"), "{result:?}");
    assert!(
        result.stderr.trim_end().ends_with("Nothing was changed."),
        "{result:?}"
    );
}

// Requirement: One context line off

#[tokio::test]
async fn the_envelope_gets_the_same_tolerance() {
    let fx = fixture();
    put(&fx.project, "a.txt", "a\nb\nc\n");
    put(&fx.project, "m.txt", "a\n\nb\nc\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n a\n invented\n-b\n+B\n c\n\
         *** Update File: m.txt\n@@\n a\n-b\n+B\n c\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "a\nB\nc\n");
    assert_eq!(get(&fx.project, "m.txt"), "a\n\nB\nc\n");
    assert!(
        result
            .stdout
            .contains("fuzzy a.txt hunk 1 of 1: context line `invented`"),
        "{result:?}"
    );
    assert!(
        result
            .stdout
            .contains("fuzzy m.txt hunk 1 of 1: line 2 of the file"),
        "{result:?}"
    );
}

#[tokio::test]
async fn envelope_fuzz_must_be_unique() {
    let fx = fixture();
    let file = "a\nb\nc\n-\na\nb\nc\n";
    put(&fx.project, "a.txt", file);
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n a\n invented\n-b\n+B\n c\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(result.stderr.contains("more than one place"), "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), file);
}

#[tokio::test]
async fn exact_envelope_hunks_are_quiet() {
    let fx = fixture();
    put(&fx.project, "a.txt", "a\nb\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n a\n-b\n+B\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(!result.stdout.contains("fuzzy "), "{result:?}");
}

// Requirement: The closest place is shown

#[tokio::test]
async fn an_envelope_hunk_shows_the_closest_place() {
    let fx = fixture();
    put(&fx.project, "a.txt", "one\nTWO\nthree\n");
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Update File: a.txt\n@@\n one\n-two\n+2\n three\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(
        result
            .stderr
            .contains("  1 | one\n> 2 | TWO\n  3 | three\n"),
        "{result:?}"
    );
    assert!(
        result.stderr.trim_end().ends_with("Nothing was changed."),
        "{result:?}"
    );
    assert_eq!(get(&fx.project, "a.txt"), "one\nTWO\nthree\n");
}

/// The one message of input without a patch: a minimal git diff and a
/// pointer at `--help`.
fn assert_no_patch(result: &CommandResult) {
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(result.stderr.starts_with("apply-patch: "), "{result:?}");
    for word in [
        "--- a/<path>",
        "+++ b/<path>",
        "\n@@ -",
        "\n-",
        "\n+",
        "apply-patch --help",
    ] {
        assert!(result.stderr.contains(word), "{word}: {result:?}");
    }
}

#[tokio::test]
async fn not_a_patch() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = apply(&mut shell, "hello world\n").await;
    assert_no_patch(&result);
}

#[tokio::test]
async fn a_parse_error_names_the_line() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "*** Begin Patch\n*** Add File: x.txt\n+ok\nbad line\n*** End Patch\n",
    )
    .await;
    assert_eq!(result.exit_code, 2, "{result:?}");
    assert!(result.stderr.contains("line 4"), "{result:?}");
    assert!(!fx.project.join("x.txt").exists());
}

// Requirement: Exit codes and help

#[tokio::test]
async fn help_describes_the_format() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell.run("apply-patch --help").await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    let out = &result.stdout;
    assert!(out.find("diff --git a/").unwrap() < out.find("*** Begin Patch").unwrap());
    for word in [
        "--- /dev/null",
        "+++ /dev/null",
        "approximate",
        "*** Begin Patch",
        "*** Add File:",
        "*** Update File:",
        "*** Delete File:",
        "*** Move to:",
    ] {
        assert!(result.stdout.contains(word), "{word}: {result:?}");
    }
}

#[tokio::test]
async fn no_patch_at_all() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell.run("apply-patch").await;
    assert_no_patch(&result);
}

// Requirement: Input without a patch

#[tokio::test]
async fn empty_input_prose_and_bare_headers_are_no_patch() {
    let fx = fixture();
    put(&fx.project, "x.txt", "keep\n");
    let mut shell = shell(&fx.project).await;
    for result in [
        shell.run("printf '' | apply-patch").await,
        apply(&mut shell, "here is my fix\n").await,
        apply(&mut shell, "--- a/x.txt\n+++ b/x.txt\n").await,
    ] {
        assert_no_patch(&result);
    }
    assert_eq!(get(&fx.project, "x.txt"), "keep\n");
    let listing = shell.run("ls -A").await;
    assert_eq!(listing.stdout, "x.txt\n", "{listing:?}");
}

// Requirement: A patch from a file

const DIFF: &str = "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+2\n";

#[tokio::test]
async fn a_patch_from_a_file() {
    let fx = fixture();
    put(&fx.project, "a.txt", "one\ntwo\n");
    put(&fx.project, "fix.diff", DIFF);
    let mut shell = shell(&fx.project).await;
    let result = shell.run("apply-patch fix.diff").await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(result.stdout.contains("M a.txt"), "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "one\n2\n");
}

#[tokio::test]
async fn a_patch_file_relative_to_the_working_directory() {
    let fx = fixture();
    put(&fx.project, "src/a.txt", "one\ntwo\n");
    put(&fx.project, "src/fix.diff", DIFF);
    let mut shell = shell(&fx.project).await;
    let result = shell.run("cd src && apply_patch fix.diff").await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "src/a.txt"), "one\n2\n");
}

#[tokio::test]
async fn a_missing_patch_file() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell.run("apply-patch nope.diff").await;
    assert_eq!(result.exit_code, 2, "{result:?}");
    assert!(result.stderr.contains("nope.diff"), "{result:?}");
    for word in ["stdin", "as a file", "the one argument"] {
        assert!(result.stderr.contains(word), "{word}: {result:?}");
    }
}

// Requirement: Checking a patch

#[tokio::test]
async fn check_only() {
    let fx = fixture();
    put(&fx.project, "a.txt", "one\ntwo\n");
    let mut shell = shell(&fx.project).await;
    let result = shell
        .run(&format!(
            "apply-patch --check <<'EOF'\n{DIFF}--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1 @@\n+n\nEOF\n"
        ))
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(result.stdout.contains("M a.txt"), "{result:?}");
    assert!(result.stdout.contains("A n.txt"), "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "one\ntwo\n");
    assert!(!fx.project.join("n.txt").exists());

    let result = shell
        .run("apply-patch --check <<'EOF'\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-nope\n+x\nEOF\n")
        .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(result.stderr.contains("hunk 1 of 1"), "{result:?}");
}

// Requirement: Paths confined to /work and kept out of .git

#[tokio::test]
async fn reaching_into_git() {
    let fx = fixture();
    fs::create_dir_all(fx.project.join(".git").join("hooks")).unwrap();
    put(&fx.project, "vendor/x/.git/config", "[core]\n");
    let mut shell = shell(&fx.project).await;
    for path in [".git/hooks/pre-commit", "vendor/x/.git/config"] {
        let op = if path.ends_with("config") {
            format!("*** Update File: {path}\n@@\n-[core]\n+[evil]\n")
        } else {
            format!("*** Add File: {path}\n+x\n")
        };
        let result = apply(&mut shell, &format!("*** Begin Patch\n{op}*** End Patch\n")).await;
        assert_eq!(result.exit_code, 1, "{result:?}");
        assert!(result.stderr.contains(path), "{result:?}");
        assert!(
            result.stderr.contains(".git cannot be written"),
            "{result:?}"
        );
    }
    assert!(!fx.project.join(".git/hooks/pre-commit").exists());
    assert_eq!(get(&fx.project, "vendor/x/.git/config"), "[core]\n");
}

#[tokio::test]
async fn reaching_outside_work() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    for path in ["../outside.txt", "/tmp/x.txt"] {
        let result = apply(
            &mut shell,
            &format!("*** Begin Patch\n*** Add File: {path}\n+x\n*** End Patch\n"),
        )
        .await;
        assert_eq!(result.exit_code, 1, "{result:?}");
        assert!(result.stderr.contains(path), "{result:?}");
        assert!(
            result
                .stderr
                .contains("only files under /work can be changed"),
            "{result:?}"
        );
    }
    assert!(!fx.project.parent().unwrap().join("outside.txt").exists());
    assert_eq!(shell.run("ls /tmp/x.txt").await.exit_code, 2);
}

#[tokio::test]
async fn relative_to_the_working_directory() {
    let fx = fixture();
    fs::create_dir(fx.project.join("src")).unwrap();
    let mut shell = shell(&fx.project).await;
    let result = shell
        .run("cd src\napply-patch <<'EOF'\n*** Begin Patch\n*** Add File: x.txt\n+x\n*** End Patch\nEOF")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(get(&fx.project, "src/x.txt"), "x\n");
}

// The same rules for git diffs

#[tokio::test]
async fn a_git_diff_reaching_into_git_or_outside_work() {
    let fx = fixture();
    fs::create_dir_all(fx.project.join(".git").join("hooks")).unwrap();
    let mut shell = shell(&fx.project).await;
    for (path, why) in [
        (".git/hooks/pre-commit", ".git cannot be written"),
        ("../outside.txt", "only files under /work can be changed"),
    ] {
        let result = apply(
            &mut shell,
            &format!("--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+x\n"),
        )
        .await;
        assert_eq!(result.exit_code, 1, "{result:?}");
        assert!(result.stderr.contains(path), "{result:?}");
        assert!(result.stderr.contains(why), "{result:?}");
    }
    assert!(!fx.project.join(".git/hooks/pre-commit").exists());
    assert!(!fx.project.parent().unwrap().join("outside.txt").exists());
}

#[tokio::test]
async fn a_git_diff_written_late_is_rolled_back() {
    let fx = fixture();
    fs::create_dir_all(fx.project.join(".git")).unwrap();
    put(&fx.project, "a.txt", "before\n");
    std::os::unix::fs::symlink(".git", fx.project.join("gl")).unwrap();
    let mut shell = shell(&fx.project).await;
    let result = apply(
        &mut shell,
        "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-before\n+after\n\
         --- /dev/null\n+++ b/gl/hooks-x\n@@ -0,0 +1 @@\n+x\n",
    )
    .await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert_eq!(get(&fx.project, "a.txt"), "before\n");
    assert!(!fx.project.join(".git").join("hooks-x").exists());
}
