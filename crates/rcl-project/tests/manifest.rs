//! The section `lint` of `runcil.yaml`.

use rcl_lint::Level;
use rcl_project::lint_levels;

#[test]
fn levels_by_the_names_of_rules() {
    let text = "language: 1\nlimits:\n  maxFileSize: 64MiB\nlint:\n  unused-nolint: error\n  camel-case: off\n  shell-in-exec: \"advice\"\n";
    let levels = lint_levels(text).expect("a valid manifest");
    assert_eq!(levels.len(), 3);
    assert_eq!(levels["unused-nolint"], Level::Error);
    assert_eq!(levels["camel-case"], Level::Off);
    assert_eq!(levels["shell-in-exec"], Level::Advice);
}

#[test]
fn a_manifest_without_levels() {
    for text in ["", "language: 1\n", "# no keys\n"] {
        assert_eq!(lint_levels(text).map(|l| l.len()), Ok(0), "{text:?}");
    }
}

#[test]
fn every_error_of_the_section_lint() {
    // Rows: the manifest, and the line, column and a word of each error.
    type Row = (&'static str, &'static [(usize, usize, &'static str)]);
    let rows: &[Row] = &[
        (
            "lint:\n  no-such-rule: error\n  camel-case: warn\n  RCL7013: off\n",
            &[
                (2, 3, "no-such-rule"),
                (3, 15, "camel-case"),
                (4, 3, "RCL7013"),
            ],
        ),
        (
            "lint:\n  camel-case: off\n  camel-case: error\n",
            &[(3, 3, "twice")],
        ),
        ("lint: [camel-case]\n", &[(1, 7, "mapping")]),
        ("lint:\n  camel-case: [off]\n", &[(2, 15, "camel-case")]),
        ("- lint\n", &[(1, 1, "mapping")]),
        ("lint: {camel-case: off\n", &[(2, 1, "")]),
    ];
    for (text, want) in rows {
        let errors = lint_levels(text).expect_err(text);
        assert_eq!(errors.len(), want.len(), "{text:?}: {errors:?}");
        for (error, (line, column, word)) in errors.iter().zip(want.iter()) {
            assert_eq!((error.line, error.column), (*line, *column), "{text:?}");
            assert!(error.message.contains(word), "{text:?}: {error:?}");
        }
    }
}
