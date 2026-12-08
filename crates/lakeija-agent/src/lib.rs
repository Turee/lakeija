//! The lakeija agent: one run of a model that works through a virtual bash.
//!
//! The walking skeleton only has a placeholder; the shell, the model port and the
//! loop arrive in later verticals.

/// The name of this crate, for diagnostics.
pub const CRATE_NAME: &str = "lakeija-agent";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_is_lakeija_agent() {
        assert_eq!(CRATE_NAME, "lakeija-agent");
    }
}
