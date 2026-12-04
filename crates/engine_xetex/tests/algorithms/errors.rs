//! Error reporting.

use crate::{run, run_with};

#[test]
fn halt_on_error_still_logs_the_help() {
    let r = run_with("\\undefined\n\\message{after}", true);
    assert_eq!(r.errors(), ["Undefined control sequence."]);
    assert_eq!(
        r.lines_starting("The control sequence"),
        ["The control sequence at the end of the top line"]
    );
    assert!(!r.log.contains("after"));
}

#[test]
fn partokenname_takes_no_prefix_and_ends_assignments() {
    let r = run(r"\count1=0 \def\p{\advance\count1 by 1 }
\global\partokenname\p

\font\x=cmr10 \x \accent65 \partokenname\p x\par

\showthe\count1");
    assert_eq!(
        r.errors(),
        ["You can't use a prefix with `\\partokenname'."]
    );
    assert_eq!(r.shown(), ["2"]);
}

#[test]
fn a_bad_prevgraf_reports_the_message_as_logged() {
    let r = run(r"\prevgraf=-1");
    assert_eq!(r.errors(), ["Bad \\prevgraf (-1)."]);
    assert_eq!(r.reports, ["texput.tex:5: Bad \\prevgraf (-1)"]);
}

#[test]
fn a_missing_delimiter_is_reported() {
    let r = run(r"$\left x\right.$");
    assert_eq!(
        r.reports,
        [
            "texput.tex:5: Missing delimiter (. inserted)",
            "texput.tex:5: Math formula deleted: Insufficient symbol fonts",
        ]
    );
}

#[test]
fn a_lost_character_is_reported_as_an_error() {
    let r = run(r"\tracinglostchars=3 \font\x=cmr10 \x \char150 \par");
    assert_eq!(
        r.errors(),
        ["Missing character: There is no ^^96 (\"96) in font cmr10."]
    );
    assert_eq!(
        r.reports,
        ["texput.tex:5: Missing character: There is no ^^96 (\"96) in font cmr10"]
    );
}

#[test]
fn dumping_inside_a_group_is_fatal() {
    let r = run(r"\begingroup\dump");
    assert_eq!(r.errors(), ["You can't dump inside a group."]);
    assert_eq!(r.reports, ["!You can't dump inside a group"]);
    assert!(!r.log.contains("Beginning to dump"));
}

#[test]
fn an_outer_macro_in_an_argument_is_reported_once() {
    let r = run(r"\outer\def\o{}\def\a#1{}\a{\o}");
    assert_eq!(
        r.errors(),
        [
            r"Forbidden control sequence found while scanning use of \a.",
            "Too many }'s."
        ]
    );
}

#[test]
fn an_extra_brace_ends_a_long_argument_as_a_runaway() {
    let r = run(r"\long\def\a#1{}\a}");
    assert_eq!(
        r.errors(),
        [
            r"Argument of \a has an extra }.",
            r"Paragraph ended before \a was complete.",
            "Too many }'s."
        ]
    );
}

#[test]
fn an_outer_macro_in_skipped_text_names_the_conditional_and_line() {
    let r = run(r"\outer\def\o{}\iffalse \o\fi");
    assert_eq!(
        r.errors(),
        [
            r"Incomplete \iffalse; all text was ignored after line 5.",
            r"Extra \fi."
        ]
    );
}

#[test]
fn an_outer_macro_names_the_scan_it_interrupts() {
    let cases: [(&str, &[&str]); 3] = [
        (
            r"\outer\def\o{}\def\d{\o}",
            &[
                r"Forbidden control sequence found while scanning definition of \d.",
                "Too many }'s.",
            ],
        ),
        (
            r"\outer\def\o{}\message{\o}",
            &[
                r"Forbidden control sequence found while scanning text of \message.",
                "Too many }'s.",
            ],
        ),
        (
            r"\outer\def\o{}\halign{#\o\cr}",
            &[
                r"Forbidden control sequence found while scanning preamble of \halign.",
                r"Misplaced \cr.",
                "Too many }'s.",
            ],
        ),
    ];
    for (src, expected) in cases {
        assert_eq!(run(src).errors(), expected, "{src}");
    }
}

#[test]
fn a_file_name_scanned_in_a_definition_reports_the_definition() {
    let r = run(r"\outer\def\o{}\edef\x{\input \o}");
    assert_eq!(
        r.errors(),
        [
            r"Forbidden control sequence found while scanning definition of \x.",
            r"Forbidden control sequence found while scanning definition of \x.",
            "I can't find file `}'.",
            "Emergency stop.",
        ]
    );
    let r = run(r"\outer\def\o{}\edef\x{\input{\o}}");
    assert_eq!(
        r.errors(),
        [
            r"Forbidden control sequence found while scanning text of \input.",
            "I can't find file `\" \"'.",
            "Emergency stop.",
        ]
    );
}
