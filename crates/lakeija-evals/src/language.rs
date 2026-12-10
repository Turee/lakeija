//! The languages whose tests `sandbox-test` runs: one row per language.
//!
//! Only Python is in the table. Another language adds a row and its
//! toolchain in `flake.nix`, plus whatever its tests need in the jail.

/// One language: how its tests run in the jail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    /// Its name on the command line (`sandbox-test <name>`).
    pub name: &'static str,
    /// Its directory in the polyglot benchmark.
    pub benchmark_dir: &'static str,
    /// The name of its registered test command in an imported task.
    pub test_command: &'static str,
    /// The program that runs the tests, found on the harness's `PATH`.
    pub program: &'static str,
    /// The program's arguments, before the caller's.
    pub args: &'static [&'static str],
    /// The arguments of a run of the program that only shows that it starts.
    pub probe_args: &'static [&'static str],
    /// The jail's environment beyond `PATH`, `HOME` and `LANG`.
    pub env: &'static [(&'static str, &'static str)],
}

/// Every language, by name.
pub const LANGUAGES: &[Language] = &[Language {
    name: "python",
    benchmark_dir: "python",
    test_command: "test-python",
    program: "python3",
    args: &["-m", "pytest", "-q", "-p", "no:cacheprovider"],
    probe_args: &["-I", "-S", "-c", ""],
    env: &[("PYTHONDONTWRITEBYTECODE", "1")],
}];

/// The language called `name`.
pub fn language(name: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|language| language.name == name)
}

/// The names of all languages, for messages.
pub fn names() -> Vec<&'static str> {
    LANGUAGES.iter().map(|language| language.name).collect()
}
