//! Finds the pinned files of the specification, and fetches them if they are
//! missing, so that a new clone builds with `cargo build` alone.

fn main() {
    let spec = rcl_spec::for_build();
    let codes = spec.join("spec/diagnostics.yaml");
    assert!(
        codes.is_file(),
        "{} is missing from the pinned specification",
        codes.display()
    );
}
