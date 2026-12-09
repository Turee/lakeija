//! Where the session directory is, from the environment.

use std::collections::HashMap;
use std::path::PathBuf;

use lakeija_config::Dirs;

fn dirs(pairs: &[(&str, &str)]) -> Dirs {
    let env: HashMap<String, String> = pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    Dirs::from_env(&env)
}

#[test]
fn state_home_set() {
    let dirs = dirs(&[("XDG_STATE_HOME", "/state"), ("HOME", "/home/me")]);
    assert_eq!(
        dirs.sessions_dir(),
        Some(PathBuf::from("/state/lakeija/sessions"))
    );
}

#[test]
fn state_home_empty_counts_as_unset() {
    let dirs = dirs(&[("XDG_STATE_HOME", ""), ("HOME", "/home/me")]);
    assert_eq!(dirs.state_home, None);
    assert_eq!(
        dirs.sessions_dir(),
        Some(PathBuf::from("/home/me/.local/state/lakeija/sessions"))
    );
}

#[test]
fn state_home_unset_falls_back_to_home() {
    let dirs = dirs(&[("HOME", "/home/me")]);
    assert_eq!(
        dirs.sessions_dir(),
        Some(PathBuf::from("/home/me/.local/state/lakeija/sessions"))
    );
}

#[test]
fn neither_known() {
    assert_eq!(dirs(&[]).sessions_dir(), None);
    assert_eq!(dirs(&[("XDG_STATE_HOME", "")]).sessions_dir(), None);
}

#[test]
fn state_home_without_home() {
    let dirs = dirs(&[("XDG_STATE_HOME", "/state")]);
    assert_eq!(
        dirs.sessions_dir(),
        Some(PathBuf::from("/state/lakeija/sessions"))
    );
}
