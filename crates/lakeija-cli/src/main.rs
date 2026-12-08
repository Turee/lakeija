//! The `lakeija` command-line program.
//!
//! The walking skeleton only prints its name and version; `lakeija run` arrives in a later
//! vertical.

fn main() {
    println!("lakeija {}", env!("CARGO_PKG_VERSION"));
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!env!("CARGO_PKG_VERSION").is_empty());
    }
}
