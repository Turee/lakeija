//! Configuration for lakeija.
//!
//! The model settings come from the environment; this crate holds the code that
//! resolves them. The walking skeleton only has a placeholder.

/// The name of this crate, for diagnostics.
pub const CRATE_NAME: &str = "lakeija-config";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_is_lakeija_config() {
        assert_eq!(CRATE_NAME, "lakeija-config");
    }
}
