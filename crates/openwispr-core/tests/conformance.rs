//! Runs the cross-language conformance vectors in
//! `shared/test-vectors/postprocess.json` (also consumed by Kotlin and TS).

use std::path::PathBuf;

use openwispr_core::{postprocess, PostProcessOptions};
use serde::Deserialize;

#[derive(Deserialize)]
struct Vectors {
    version: u32,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    input: String,
    options: PostProcessOptions,
    expected: String,
}

fn load_vectors() -> Vectors {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../shared/test-vectors/postprocess.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid {}: {e}", path.display()))
}

#[test]
fn postprocess_vectors() {
    let vectors = load_vectors();
    assert_eq!(vectors.version, 1, "unsupported vector file version");
    assert!(
        vectors.cases.len() >= 25,
        "spec requires at least 25 cases, found {}",
        vectors.cases.len()
    );

    let failures: Vec<String> = vectors
        .cases
        .iter()
        .filter_map(|case| {
            let actual = postprocess(&case.input, &case.options);
            (actual != case.expected).then(|| {
                format!(
                    "case {:?}\n  input:    {:?}\n  expected: {:?}\n  actual:   {:?}",
                    case.name, case.input, case.expected, actual
                )
            })
        })
        .collect();

    assert!(
        failures.is_empty(),
        "{} of {} conformance cases failed:\n{}",
        failures.len(),
        vectors.cases.len(),
        failures.join("\n")
    );
}

#[test]
fn case_names_are_unique() {
    let vectors = load_vectors();
    let mut names: Vec<&str> = vectors.cases.iter().map(|c| c.name.as_str()).collect();
    names.sort_unstable();
    let before = names.len();
    names.dedup();
    assert_eq!(
        before,
        names.len(),
        "duplicate case names in postprocess.json"
    );
}
