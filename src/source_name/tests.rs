use std::ffi::{OsStr, OsString};

use super::*;
use Language::{Cpp, Python};
use SourceVariant::{Named, Numbered, Primary};

const LABELS: [&str; 7] = ["A", "B", "C", "D", "E", "F", "G"];

/// 32 nines: the largest numbered source.
const MAX_NUMBER_TEXT: &str = "99999999999999999999999999999999";

fn parse(labels: &[&str], file_name: &str) -> Option<SourceName> {
    parse_source_name(labels.iter().copied(), OsStr::new(file_name))
}

#[track_caller]
fn assert_source(
    labels: &[&str],
    file_name: &str,
    index: &str,
    language: Language,
    variant: SourceVariant<'_>,
) {
    let source =
        parse(labels, file_name).unwrap_or_else(|| panic!("{file_name:?} should be a source"));
    assert_eq!(source.file_name(), file_name);
    assert_eq!(source.index(), index, "index of {file_name:?}");
    assert_eq!(source.language(), language, "language of {file_name:?}");
    assert_eq!(source.variant(), variant, "variant of {file_name:?}");
}

#[track_caller]
fn assert_not_source(labels: &[&str], file_name: &str) {
    assert_eq!(
        parse(labels, file_name),
        None,
        "{file_name:?} must not be a source"
    );
}

/// The next name in a directory whose regular files are `regular_files` and
/// whose other entries (directories, links, ...) are `other_entries`, the way
/// a caller that lists a Contest directory is expected to pass them.
fn next_in(
    labels: &[&str],
    index: &str,
    language: Language,
    regular_files: &[&str],
    other_entries: &[&str],
) -> Result<String, NextSourceNameError> {
    let sources: Vec<SourceName> = regular_files
        .iter()
        .filter_map(|name| parse(labels, name))
        .collect();
    let reserved = regular_files
        .iter()
        .chain(other_entries)
        .map(|name| OsStr::new(*name));
    next_source_name(labels.iter().copied(), index, language, &sources, reserved)
        .map(|source| source.file_name().to_owned())
}

fn numbered_name(index: &str, number: u128, extension: &str) -> String {
    format!("{index}.{number}.{extension}")
}

#[cfg(unix)]
fn non_utf8_name(before: &str, after: &str) -> OsString {
    use std::os::unix::ffi::OsStringExt;

    let mut bytes = before.as_bytes().to_vec();
    bytes.push(0xff);
    bytes.extend_from_slice(after.as_bytes());
    OsString::from_vec(bytes)
}

#[cfg(windows)]
fn non_utf8_name(before: &str, after: &str) -> OsString {
    use std::os::windows::ffi::OsStringExt;

    let mut wide: Vec<u16> = before.encode_utf16().collect();
    wide.push(0xd800);
    wide.extend(after.encode_utf16());
    OsString::from_wide(&wide)
}

// 7.1 Accepted names

#[test]
fn primary_sources_in_each_language() {
    assert_source(&LABELS, "D.cpp", "D", Cpp, Primary);
    assert_source(&LABELS, "D.py", "D", Python, Primary);
}

#[test]
fn classification_table_from_the_specification() {
    let cases = [
        ("D.cpp", Primary),
        ("D.2.cpp", Numbered(2)),
        ("D.100.cpp", Numbered(100)),
        ("D.1.cpp", Named("1")),
        ("D.02.cpp", Named("02")),
        ("D.0.cpp", Named("0")),
        ("D.retry.cpp", Named("retry")),
    ];
    for (file_name, variant) in cases {
        assert_source(&LABELS, file_name, "D", Cpp, variant);
    }
}

#[test]
fn numbered_sources() {
    assert_source(&LABELS, "D.2.cpp", "D", Cpp, Numbered(2));
    assert_source(&LABELS, "D.3.py", "D", Python, Numbered(3));
    assert_source(&LABELS, "D.9.cpp", "D", Cpp, Numbered(9));
    assert_source(&LABELS, "D.10.cpp", "D", Cpp, Numbered(10));
    assert_source(&LABELS, "D.100.py", "D", Python, Numbered(100));
}

#[test]
fn named_sources_use_ascii_letters_digits_underscore_and_hyphen() {
    for name in [
        "retry",
        "editorial",
        "Retry",
        "a_b-C9",
        "_",
        "-",
        "2x",
        "x2",
        "--",
        "1_0",
    ] {
        let file_name = format!("D.{name}.cpp");
        assert_source(&LABELS, &file_name, "D", Cpp, Named(name));
    }
    assert_source(&LABELS, "D.editorial.py", "D", Python, Named("editorial"));
}

#[test]
fn named_sources_are_case_sensitive_and_distinct() {
    let lower = parse(&LABELS, "D.retry.cpp").unwrap();
    let upper = parse(&LABELS, "D.Retry.cpp").unwrap();
    assert_eq!(lower.variant(), Named("retry"));
    assert_eq!(upper.variant(), Named("Retry"));
    assert_ne!(lower, upper);
}

#[test]
fn alternate_names_of_one_and_thirty_two_characters() {
    assert_source(&LABELS, "D.x.cpp", "D", Cpp, Named("x"));
    let longest = "abcdefghijklmnopqrstuvwxyz_-0123";
    assert_eq!(longest.len(), 32);
    let file_name = format!("D.{longest}.py");
    assert_source(&LABELS, &file_name, "D", Python, Named(longest));
}

#[test]
fn labels_are_taken_from_metadata_without_assuming_their_shape() {
    let labels = ["A1", "A2", "Ex", "1", "053", "H"];
    assert_source(&labels, "A1.cpp", "A1", Cpp, Primary);
    assert_source(&labels, "A1.2.cpp", "A1", Cpp, Numbered(2));
    assert_source(&labels, "A2.retry.py", "A2", Python, Named("retry"));
    assert_source(&labels, "Ex.py", "Ex", Python, Primary);
    assert_source(&labels, "Ex.retry.py", "Ex", Python, Named("retry"));
    assert_source(&labels, "1.cpp", "1", Cpp, Primary);
    assert_source(&labels, "1.2.cpp", "1", Cpp, Numbered(2));
    assert_source(&labels, "1.1.cpp", "1", Cpp, Named("1"));
    assert_source(&labels, "053.cpp", "053", Cpp, Primary);
    assert_source(&labels, "053.02.cpp", "053", Cpp, Named("02"));
    assert_source(&labels, "053.3.py", "053", Python, Numbered(3));
    // Labels absent from the metadata are not sources, whatever they look like.
    assert_not_source(&labels, "A.cpp");
    assert_not_source(&labels, "A3.cpp");
    assert_not_source(&labels, "2.cpp");
    assert_not_source(&labels, "53.cpp");
}

#[test]
fn labels_with_periods() {
    let labels = ["A", "A.2", "B.x"];
    assert_source(&labels, "A.2.cpp", "A.2", Cpp, Primary);
    assert_source(&labels, "A.2.3.cpp", "A.2", Cpp, Numbered(3));
    assert_source(&labels, "A.2.retry.py", "A.2", Python, Named("retry"));
    assert_source(&labels, "A.3.cpp", "A", Cpp, Numbered(3));
    assert_source(&labels, "B.x.cpp", "B.x", Cpp, Primary);
    assert_source(&labels, "B.x.y.cpp", "B.x", Cpp, Named("y"));
    // `B` is not a label, so `B.x.cpp` is never read as `B` with name `x`,
    // and the first period is never used to split.
    assert_not_source(&labels, "B.cpp");
    assert_not_source(&labels, "B.y.cpp");
}

#[test]
fn exact_label_match_wins_over_an_alternate_reading() {
    for labels in [["A", "A.2"], ["A.2", "A"]] {
        assert_source(&labels, "A.2.cpp", "A.2", Cpp, Primary);
    }
    for labels in [["A", "A.retry"], ["A.retry", "A"]] {
        assert_source(&labels, "A.retry.py", "A.retry", Python, Primary);
    }
    // Without the longer label the same names are alternates of `A`.
    assert_source(&["A"], "A.2.cpp", "A", Cpp, Numbered(2));
    assert_source(&["A"], "A.retry.py", "A", Python, Named("retry"));
}

#[test]
fn accessors_are_views_of_the_file_name() {
    let source = parse(&["A", "A.2"], "A.2.retry.cpp").unwrap();
    assert_eq!(source.file_name(), "A.2.retry.cpp");
    assert_eq!(source.index(), "A.2");
    assert_eq!(source.stem(), "A.2.retry");
    assert_eq!(source.language(), Cpp);
    assert_eq!(source.variant(), Named("retry"));

    let primary = parse(&LABELS, "D.py").unwrap();
    assert_eq!(primary.stem(), "D");
    assert_eq!(primary.index(), "D");
}

#[test]
fn non_ascii_labels_keep_utf8_byte_boundaries() {
    let labels = ["問題", "問題.β", "Ω"];
    let cases = [
        ("問題.β.cpp", "問題.β", Cpp, Primary, "問題.β"),
        ("問題.β.py", "問題.β", Python, Primary, "問題.β"),
        ("問題.β.2.py", "問題.β", Python, Numbered(2), "問題.β.2"),
        ("問題.β.10.cpp", "問題.β", Cpp, Numbered(10), "問題.β.10"),
        (
            "問題.β.retry.cpp",
            "問題.β",
            Cpp,
            Named("retry"),
            "問題.β.retry",
        ),
        ("問題.β.02.py", "問題.β", Python, Named("02"), "問題.β.02"),
        ("問題.cpp", "問題", Cpp, Primary, "問題"),
        ("問題.3.cpp", "問題", Cpp, Numbered(3), "問題.3"),
        ("問題.x.py", "問題", Python, Named("x"), "問題.x"),
        ("Ω.py", "Ω", Python, Primary, "Ω"),
        ("Ω.2.cpp", "Ω", Cpp, Numbered(2), "Ω.2"),
        ("Ω.retry.py", "Ω", Python, Named("retry"), "Ω.retry"),
    ];
    for (file_name, index, language, variant, stem) in cases {
        // Each label is longer in bytes than in characters, so mixing the two
        // up moves a slice boundary.
        assert_ne!(index.len(), index.chars().count(), "{index:?}");
        let source =
            parse(&labels, file_name).unwrap_or_else(|| panic!("{file_name:?} should be a source"));
        assert_eq!(source.file_name(), file_name);
        assert_eq!(source.index(), index, "index of {file_name:?}");
        assert_eq!(source.stem(), stem, "stem of {file_name:?}");
        assert_eq!(source.language(), language, "language of {file_name:?}");
        assert_eq!(source.variant(), variant, "variant of {file_name:?}");
        assert_round_trip_with(&labels, &source);
    }

    // Alternate names stay ASCII.
    for file_name in ["問題.β.別解.cpp", "問題.β.β.py", "Ω.Ω.cpp", "問題.é.py"] {
        assert_not_source(&labels, file_name);
    }
    assert_not_source(&labels, "問題.β_gen.py");
    assert_not_source(&labels, "Ω_brute.py");
    assert_eq!(
        next_in(
            &labels,
            "問題.β",
            Cpp,
            &["問題.β.cpp", "問題.β.2.cpp", "問題.β.retry.cpp"],
            &["問題.β.3.CPP"]
        )
        .as_deref(),
        Ok("問題.β.4.cpp")
    );
}

// 7.2 Rejected names

#[test]
fn empty_and_unknown_labels_are_rejected() {
    assert_not_source(&LABELS, "");
    assert_not_source(&LABELS, "Z.cpp");
    assert_not_source(&LABELS, "Z.2.cpp");
    assert_not_source(&LABELS, "Z.retry.py");
    assert_not_source(&[], "D.cpp");
}

#[test]
fn only_exact_supported_extensions_select_a_language() {
    for file_name in [
        "D",
        "D.",
        "D.c",
        "D.cc",
        "D.cxx",
        "D.hpp",
        "D.rs",
        "D.txt",
        "D.pyc",
        "D.cpp.tmp",
        "D.CPP",
        "D.Cpp",
        "D.PY",
        "D.Py",
        "D.2.CPP",
        "D.retry.PY",
        "D.cpp~",
        "D.py~",
    ] {
        assert_not_source(&LABELS, file_name);
    }
}

#[test]
fn invalid_alternate_names_are_rejected() {
    let too_long = "abcdefghijklmnopqrstuvwxyz_-01234";
    assert_eq!(too_long.len(), 33);
    let too_many_digits = format!("1{MAX_NUMBER_TEXT}");
    assert_eq!(too_many_digits.len(), 33);
    for name in [
        "",
        too_long,
        too_many_digits.as_str(),
        "re try",
        "a+b",
        "a~",
        "a#",
        "a@b",
        "a,b",
        "a=b",
        "a(b)",
        "a'b",
        "別解",
        "ré",
        "Ａ",
        "x\u{301}",
    ] {
        assert_not_source(&LABELS, &format!("D.{name}.cpp"));
    }
    // A period inside the name makes the part before the last period an
    // unknown label.
    assert_not_source(&LABELS, "D.retry.v2.cpp");
    assert_not_source(&LABELS, "D.a.b.py");
}

#[test]
fn path_separators_and_traversal_are_rejected() {
    for file_name in [
        "x/D.cpp",
        "D/2.cpp",
        "D.2/x.cpp",
        "/D.cpp",
        "D.cpp/",
        "../D.cpp",
        "..\\D.cpp",
        "D\\2.cpp",
        "D.2\\.cpp",
        ".",
        "..",
        "./D.cpp",
        "D.cpp/..",
        "C:D.cpp",
    ] {
        assert_not_source(&LABELS, file_name);
    }
}

#[test]
fn control_characters_are_rejected() {
    for file_name in [
        "D\u{0}.cpp",
        "D.\u{0}.cpp",
        "D\n.cpp",
        "D.a\tb.cpp",
        "D.cpp\r",
        "\u{1f}D.cpp",
        "D.\u{7}.py",
    ] {
        assert_not_source(&LABELS, file_name);
    }
}

#[test]
fn names_rejected_by_the_existing_path_component_rule_are_rejected() {
    for file_name in [
        "D.cpp.",
        "D.cpp ",
        "D.a:b.cpp",
        "D.a|b.cpp",
        "D.a?.cpp",
        "D.a*.cpp",
        "D.a\"b.cpp",
        "D.<x>.cpp",
    ] {
        assert_not_source(&LABELS, file_name);
    }
    // Labels that the metadata rules reject are never matched, even when a
    // caller passes them. `CON` is a reserved Windows device name.
    let unsafe_labels = [
        "CON", "COM1", "LPT¹", "NUL", "AUX", "", "D.", "D ", "../D", "a/b",
    ];
    for file_name in [
        "CON.cpp",
        "COM1.2.cpp",
        "LPT¹.py",
        "NUL.retry.cpp",
        "AUX.2.py",
        ".cpp",
        ".2.cpp",
        "D..cpp",
        "D .cpp",
        "../D.cpp",
        "a/b.cpp",
    ] {
        assert_not_source(&unsafe_labels, file_name);
    }
}

#[test]
fn names_that_are_not_utf8_are_rejected_without_panicking() {
    for name in [
        non_utf8_name("D.", ".cpp"),
        non_utf8_name("D", ".cpp"),
        non_utf8_name("D.cpp", ""),
        non_utf8_name("", "D.cpp"),
    ] {
        assert_eq!(parse_source_name(LABELS, &name), None, "{name:?}");
    }
}

#[test]
fn stress_helpers_are_not_sources() {
    for file_name in ["D_gen.py", "D_brute.py", "D_gen.cpp", "D_brute.cpp"] {
        assert_not_source(&LABELS, file_name);
    }
}

#[test]
fn stress_helpers_of_known_labels_are_excluded_before_alternates() {
    for labels in [["A", "A.2"], ["A.2", "A"]] {
        assert_source(&labels, "A.2.cpp", "A.2", Cpp, Primary);
        assert_source(&labels, "A.2.py", "A.2", Python, Primary);
        assert_not_source(&labels, "A.2_gen.py");
        assert_not_source(&labels, "A.2_brute.py");
        assert_not_source(&labels, "A_gen.py");
        assert_not_source(&labels, "A_brute.py");
        // `A.3` is not a label, so `A.3_gen.py` is no Stress helper.
        assert_source(&labels, "A.3_gen.py", "A", Python, Named("3_gen"));
        assert_source(&labels, "A.2.retry.py", "A.2", Python, Named("retry"));
        // Stress helpers are Python files only.
        assert_source(&labels, "A.2_gen.cpp", "A", Cpp, Named("2_gen"));
        assert_source(&labels, "A.2_brute.cpp", "A", Cpp, Named("2_brute"));
        // The helper name must match exactly.
        assert_source(&labels, "A.2_GEN.py", "A", Python, Named("2_GEN"));
        assert_source(&labels, "A.2_gen2.py", "A", Python, Named("2_gen2"));
    }
}

#[test]
fn only_helpers_of_labels_in_the_metadata_are_excluded() {
    // Without label `A.2`, a name ending in `_gen.py` is an ordinary alternate.
    assert_source(&["A"], "A.2_gen.py", "A", Python, Named("2_gen"));
    assert_source(&["A"], "A.x_brute.py", "A", Python, Named("x_brute"));
    // A label rejected by the metadata rules (`A.` ends with a period) does
    // not own helpers either, although `A._gen.py` is a valid file name.
    assert_source(&["A", "A."], "A._gen.py", "A", Python, Named("_gen"));
    assert_source(&["A", "A."], "A._brute.py", "A", Python, Named("_brute"));
}

#[test]
fn a_label_shaped_like_a_helper_keeps_its_primary_source() {
    let permutations = [
        ["A", "A.2", "A.2_gen"],
        ["A", "A.2_gen", "A.2"],
        ["A.2", "A", "A.2_gen"],
        ["A.2", "A.2_gen", "A"],
        ["A.2_gen", "A", "A.2"],
        ["A.2_gen", "A.2", "A"],
    ];
    for labels in permutations {
        assert_source(&labels, "A.2_gen.py", "A.2_gen", Python, Primary);
        assert_source(&labels, "A.2_gen.cpp", "A.2_gen", Cpp, Primary);
        assert_source(&labels, "A.2_gen.2.py", "A.2_gen", Python, Numbered(2));
        assert_not_source(&labels, "A.2_brute.py");
        assert_not_source(&labels, "A.2_gen_gen.py");
        assert_not_source(&labels, "A.2_gen_brute.py");
    }
}

#[test]
fn editor_and_tool_temporary_files_are_not_sources() {
    for file_name in [
        "_D.cpp",
        "D_gen.py",
        "D_brute.py",
        "D.cpp~",
        ".D.cpp.swp",
        ".D.cpp.swo",
        "#D.cpp#",
        ".#D.cpp",
        "D.cpp.tmp",
        "D.cpp.orig~",
        "tempCodeRunnerFile.py",
        "tempCodeRunnerFile.cpp",
        ".atc-refresh-0123456789abcdef",
        ".atc-refresh-D.cpp",
        ".atc-stress-init-D",
        "D.retry.v2.cpp",
        "D.別解.cpp",
        "D.CPP",
        "d.cpp",
        "4913",
        ".DS_Store",
    ] {
        assert_not_source(&LABELS, file_name);
    }
}

#[test]
fn labels_and_names_differing_only_in_ascii_case_are_not_sources() {
    for file_name in [
        "d.cpp",
        "d.py",
        "d.2.cpp",
        "d.retry.cpp",
        "D.CPP",
        "D.Cpp",
        "D.2.CPP",
    ] {
        assert_not_source(&LABELS, file_name);
    }
    assert_not_source(&["d"], "D.cpp");
    assert_not_source(&["ex"], "Ex.2.cpp");
}

#[test]
fn a_label_starting_with_a_period_keeps_its_primary_source() {
    // The existing rules accept such a label, so its primary source stays a
    // source for compatibility.
    let labels = [".x"];
    assert_source(&labels, ".x.cpp", ".x", Cpp, Primary);
    assert_source(&labels, ".x.2.cpp", ".x", Cpp, Numbered(2));
}

// 7.3 Numbering

#[test]
fn thirty_two_digit_numbers_are_numbered_sources() {
    assert_eq!(MAX_NUMBER_TEXT.len(), 32);
    assert_eq!(MAX_SOURCE_NUMBER.to_string(), MAX_NUMBER_TEXT);
    assert_source(
        &LABELS,
        &format!("D.{MAX_NUMBER_TEXT}.cpp"),
        "D",
        Cpp,
        Numbered(MAX_SOURCE_NUMBER),
    );
    let smallest_32_digits = format!("1{}", "0".repeat(31));
    assert_source(
        &LABELS,
        &format!("D.{smallest_32_digits}.py"),
        "D",
        Python,
        Numbered(10u128.pow(31)),
    );
    // A leading zero keeps a 32-character name, but makes it a named source.
    let padded = format!("0{}", &MAX_NUMBER_TEXT[1..]);
    let file_name = format!("D.{padded}.cpp");
    assert_source(&LABELS, &file_name, "D", Cpp, Named(&padded));
}

#[test]
fn next_name_table_from_the_specification() {
    let cases: [(&[&str], &str); 8] = [
        (&[], "D.cpp"),
        (&["D.cpp"], "D.2.cpp"),
        (&["D.cpp", "D.2.cpp"], "D.3.cpp"),
        (&["D.cpp", "D.4.cpp"], "D.5.cpp"),
        (&["D.2.cpp"], "D.3.cpp"),
        (&["D.retry.cpp"], "D.cpp"),
        (&["D.02.cpp", "D.1.cpp"], "D.cpp"),
        (&["D.py"], "D.cpp"),
    ];
    for (files, expected) in cases {
        assert_eq!(
            next_in(&LABELS, "D", Cpp, files, &[]).as_deref(),
            Ok(expected),
            "existing: {files:?}"
        );
    }
}

#[test]
fn named_sources_do_not_count_toward_the_highest_number() {
    let files = [
        "D.cpp",
        "D.retry.cpp",
        "D.1.cpp",
        "D.0.cpp",
        "D.02.cpp",
        "D.010.cpp",
    ];
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &files, &[]).as_deref(),
        Ok("D.2.cpp")
    );
}

#[test]
fn deleting_sources_never_requires_a_counter() {
    // Primary deleted: the highest remaining number still decides.
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &["D.2.cpp", "D.3.cpp"], &[]).as_deref(),
        Ok("D.4.cpp")
    );
    // A middle number deleted: the gap is not filled.
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &["D.cpp", "D.3.cpp"], &[]).as_deref(),
        Ok("D.4.cpp")
    );
    // The last number deleted: it is used again.
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &["D.cpp", "D.2.cpp"], &[]).as_deref(),
        Ok("D.3.cpp")
    );
    // Every primary and numbered source deleted: back to the primary name.
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &["D.retry.cpp"], &[]).as_deref(),
        Ok("D.cpp")
    );
}

#[test]
fn languages_are_numbered_independently() {
    let files = ["D.py", "D.2.py", "D.7.py", "D.cpp"];
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &files, &[]).as_deref(),
        Ok("D.2.cpp")
    );
    assert_eq!(
        next_in(&LABELS, "D", Python, &files, &[]).as_deref(),
        Ok("D.8.py")
    );
    assert_eq!(
        next_in(&LABELS, "D", Python, &["D.cpp", "D.5.cpp"], &[]).as_deref(),
        Ok("D.py")
    );
}

#[test]
fn problems_are_numbered_independently() {
    let files = ["A.cpp", "A.5.cpp", "E.cpp", "E.2.cpp", "D.cpp"];
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &files, &[]).as_deref(),
        Ok("D.2.cpp")
    );
    assert_eq!(
        next_in(&LABELS, "A", Cpp, &files, &[]).as_deref(),
        Ok("A.6.cpp")
    );
    assert_eq!(
        next_in(&LABELS, "B", Cpp, &files, &[]).as_deref(),
        Ok("B.cpp")
    );
}

#[test]
fn input_order_does_not_change_the_result() {
    let labels = ["A", "A.3", "D"];
    let files = ["A.cpp", "A.2.cpp", "A.retry.cpp", "D.cpp", "A.5.py"];
    let others = ["A.4.cpp", "a.5.CPP"];
    // 3 is label `A.3`, 4 and 5 are other entries; `A.5.py` is another language.
    let expected = next_in(&labels, "A", Cpp, &files, &others).unwrap();
    assert_eq!(expected, "A.6.cpp");

    let mut rng = Rng::new(0x5eed_0001);
    for _ in 0..64 {
        let mut labels = labels;
        let mut files = files;
        let mut others = others;
        rng.shuffle(&mut labels);
        rng.shuffle(&mut files);
        rng.shuffle(&mut others);
        assert_eq!(
            next_in(&labels, "A", Cpp, &files, &others).unwrap(),
            expected,
            "labels {labels:?}, files {files:?}, others {others:?}"
        );
    }
}

#[test]
fn the_same_input_always_gives_the_same_result() {
    let files = ["D.cpp", "D.2.cpp", "D.retry.cpp"];
    let first = next_in(&LABELS, "D", Cpp, &files, &["D.3.cpp"]);
    for _ in 0..8 {
        assert_eq!(next_in(&LABELS, "D", Cpp, &files, &["D.3.cpp"]), first);
    }
    assert_eq!(first.as_deref(), Ok("D.4.cpp"));
}

#[test]
fn numbers_up_to_thirty_two_digits_can_be_generated() {
    let below_max = numbered_name("D", MAX_SOURCE_NUMBER - 1, "cpp");
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &[&below_max], &[]),
        Ok(numbered_name("D", MAX_SOURCE_NUMBER, "cpp"))
    );
}

#[test]
fn no_number_follows_the_thirty_two_digit_maximum() {
    let max = format!("D.{MAX_NUMBER_TEXT}.cpp");
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &["D.cpp", &max], &[]),
        Err(NextSourceNameError::NumberExhausted)
    );
    // Lower numbers are free, but numbers never go back.
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &[&max], &[]),
        Err(NextSourceNameError::NumberExhausted)
    );
    // The other language is unaffected.
    assert_eq!(
        next_in(&LABELS, "D", Python, &[&max], &[]).as_deref(),
        Ok("D.py")
    );
}

#[test]
fn unknown_problems_are_errors() {
    for index in ["Z", "d", "", "D.2", "D "] {
        assert_eq!(
            next_in(&LABELS, index, Cpp, &[], &[]),
            Err(NextSourceNameError::UnknownProblem),
            "{index:?}"
        );
    }
    // A label that the metadata rules reject is not a problem either.
    assert_eq!(
        next_in(&["CON", "D"], "CON", Cpp, &[], &[]),
        Err(NextSourceNameError::UnknownProblem)
    );
}

#[test]
fn stale_sources_are_read_again_under_the_current_labels() {
    // `A.5.cpp` was source 5 of `A` before the metadata gained label `A.5`.
    let stale = parse_source_name(["A"], OsStr::new("A.5.cpp")).unwrap();
    assert_eq!(stale.variant(), Numbered(5));
    let primary = parse_source_name(["A"], OsStr::new("A.cpp")).unwrap();
    let reserved = [OsStr::new("A.cpp"), OsStr::new("A.5.cpp")];

    let next = next_source_name(["A", "A.5"], "A", Cpp, [&primary, &stale], reserved);
    assert_eq!(next.unwrap().file_name(), "A.2.cpp");
}

#[test]
fn removed_labels_reclassify_old_primary_sources() {
    // Under the old labels `A.5.cpp` is the primary source of `A.5`.
    let old = parse_source_name(["A", "A.5"], OsStr::new("A.5.cpp")).unwrap();
    assert_eq!(old.index(), "A.5");
    assert_eq!(old.variant(), Primary);
    // The current labels have only `A`: the same file is source 5 of `A`.
    let current = parse_source_name(["A"], OsStr::new("A.5.cpp")).unwrap();
    assert_eq!(current.index(), "A");
    assert_eq!(current.variant(), Numbered(5));

    // The old value must count as source 5 of `A`, so filtering the sources
    // by their old `index()` first would wrongly give `A.cpp`.
    let reserved = [OsStr::new("A.5.cpp")];
    let next = next_source_name(["A"], "A", Cpp, [&old], reserved);
    assert_eq!(next.unwrap().file_name(), "A.6.cpp");
}

// 7.4 Collisions

#[test]
fn another_problems_primary_name_is_never_generated() {
    let labels = ["A", "A.2"];
    assert_eq!(
        next_in(&labels, "A", Cpp, &["A.cpp"], &[]).as_deref(),
        Ok("A.3.cpp")
    );
    // Its existing primary source is not a source of `A` either.
    assert_eq!(
        next_in(&labels, "A", Cpp, &["A.cpp", "A.2.cpp"], &[]).as_deref(),
        Ok("A.3.cpp")
    );
    // A label that differs only in ASCII case is reserved the same way.
    assert_eq!(
        next_in(&["A", "a.2", "A.3"], "A", Python, &["A.py"], &[]).as_deref(),
        Ok("A.4.py")
    );
    // A label with a period gets its own numbering.
    assert_eq!(
        next_in(&labels, "A.2", Cpp, &["A.2.cpp"], &[]).as_deref(),
        Ok("A.2.2.cpp")
    );
}

#[test]
fn consecutive_reserved_names_are_skipped() {
    let others = ["D.2.cpp", "D.3.cpp", "D.4.cpp"];
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &["D.cpp"], &others).as_deref(),
        Ok("D.5.cpp")
    );
    assert_eq!(
        next_in(&["D", "D.2", "D.3"], "D", Cpp, &["D.cpp"], &["D.4.cpp"]).as_deref(),
        Ok("D.5.cpp")
    );
}

#[test]
fn names_differing_only_in_ascii_case_are_reserved() {
    for others in [["d.2.cpp"], ["D.2.CPP"], ["d.2.Cpp"]] {
        assert_eq!(
            next_in(&LABELS, "D", Cpp, &["D.cpp"], &others).as_deref(),
            Ok("D.3.cpp"),
            "{others:?}"
        );
    }
    // `d.cpp` is not a source of `D`, but `D.cpp` would be the same file on a
    // case-insensitive volume.
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &["d.cpp"], &[]).as_deref(),
        Ok("D.2.cpp")
    );
    assert_eq!(
        next_in(&["Ex"], "Ex", Python, &["EX.PY", "ex.2.py"], &[]).as_deref(),
        Ok("Ex.3.py")
    );
}

#[test]
fn entries_that_are_not_regular_files_are_reserved_but_not_counted() {
    // `D.cpp` is a directory: it is not a source, but its name is taken.
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &[], &["D.cpp"]).as_deref(),
        Ok("D.2.cpp")
    );
    // A non-regular `D.5.cpp` does not raise the highest number.
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &["D.cpp"], &["D.5.cpp", "D.2.cpp"]).as_deref(),
        Ok("D.3.cpp")
    );
    // Entries that are not UTF-8 neither block nor break the computation.
    let sources = [parse(&LABELS, "D.cpp").unwrap()];
    let weird = [non_utf8_name("D.2", ".cpp"), non_utf8_name("D.", ".cpp")];
    let reserved = weird.iter().map(OsString::as_os_str);
    let next = next_source_name(LABELS, "D", Cpp, &sources, reserved).unwrap();
    assert_eq!(next.file_name(), "D.2.cpp");
}

#[test]
fn unrelated_entries_do_not_block() {
    let others = [
        "D.02.cpp",
        "D.2.py",
        "D.2.cpp.tmp",
        "D.2.cpp~",
        ".D.2.cpp.swp",
        "D_2.cpp",
        "D.2",
        "XD.2.cpp",
        "D.2x.cpp",
        "D.1.cpp",
    ];
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &["D.cpp"], &others).as_deref(),
        Ok("D.2.cpp")
    );
}

#[test]
fn avoided_names_still_belong_to_the_requested_target() {
    let labels = ["A", "A.2", "a.3"];
    let sources = [parse(&labels, "A.cpp").unwrap()];
    let reserved = [
        OsStr::new("A.cpp"),
        OsStr::new("A.4.CPP"),
        OsStr::new("A.5.cpp"),
    ];
    let next = next_source_name(labels, "A", Cpp, &sources, reserved).unwrap();
    assert_eq!(next.file_name(), "A.6.cpp");
    assert_eq!(next.index(), "A");
    assert_eq!(next.language(), Cpp);
    assert_eq!(next.variant(), Numbered(6));
    assert_eq!(parse(&labels, next.file_name()), Some(next));
}

#[test]
fn reaching_the_limit_while_avoiding_collisions_is_an_error() {
    let below_max = numbered_name("D", MAX_SOURCE_NUMBER - 1, "cpp");
    let max = numbered_name("D", MAX_SOURCE_NUMBER, "cpp");
    assert_eq!(
        next_in(&LABELS, "D", Cpp, &[&below_max], &[&max]),
        Err(NextSourceNameError::NumberExhausted)
    );
    let max_label = format!("D.{MAX_NUMBER_TEXT}");
    assert_eq!(
        next_in(&["D", &max_label], "D", Cpp, &[&below_max], &[]),
        Err(NextSourceNameError::NumberExhausted)
    );
}

#[test]
fn every_error_has_a_message() {
    for error in [
        NextSourceNameError::UnknownProblem,
        NextSourceNameError::NumberExhausted,
        NextSourceNameError::InconsistentName,
    ] {
        assert!(!error.to_string().is_empty());
    }
}

// 7.5 Invariants

const ROUND_TRIP_LABELS: [&str; 8] = ["A", "A.2", "D", "Ex", "1", "053", "A1", "B.x"];

#[test]
fn parsing_then_composing_gives_back_the_file_name() {
    let file_names = [
        "A.cpp",
        "A.py",
        "A.2.cpp",
        "A.2.3.cpp",
        "A.3.py",
        "A.retry.cpp",
        "A.2.retry.py",
        "D.1.cpp",
        "D.02.cpp",
        "D.0.py",
        "D.a_b-C9.cpp",
        "Ex.py",
        "1.2.cpp",
        "053.02.cpp",
        "A1.x.py",
        "B.x.cpp",
        "B.x.y.cpp",
    ];
    for file_name in file_names {
        let source = parse(&ROUND_TRIP_LABELS, file_name)
            .unwrap_or_else(|| panic!("{file_name:?} should be a source"));
        assert_round_trip(&source);
    }
    let max = format!("D.{MAX_NUMBER_TEXT}.py");
    assert_round_trip(&parse(&ROUND_TRIP_LABELS, &max).unwrap());
}

#[track_caller]
fn assert_round_trip(source: &SourceName) {
    let composed = compose_file_name(source.index(), source.variant(), source.language());
    assert_eq!(composed, source.file_name());
    assert_eq!(
        format!("{}.{}", source.stem(), source.language().extension()),
        source.file_name()
    );
    assert_eq!(
        parse(&ROUND_TRIP_LABELS, &composed).as_ref(),
        Some(source),
        "{composed:?}"
    );
    match source.variant() {
        Primary => assert_eq!(source.stem(), source.index()),
        Numbered(number) => {
            assert!((2..=MAX_SOURCE_NUMBER).contains(&number));
            assert_eq!(source.stem(), format!("{}.{number}", source.index()));
        }
        Named(name) => {
            assert!(is_valid_alternate_name(name));
            assert_eq!(parse_sequence_number(name.as_bytes()), None);
        }
    }
}

#[test]
fn random_file_names_round_trip_whenever_they_parse() {
    const HEADS: [&str; 12] = [
        "A", "a", "A.2", "Ex", "1", "053", "B.x", "B", "D", "Z", "", "_D",
    ];
    const SEPARATORS: [&str; 6] = [".", ".", ".", "_", "~", " "];
    const MIDDLES: [&str; 14] = [
        "2",
        "02",
        "1",
        "0",
        "10",
        "x",
        "retry",
        "-",
        "_",
        "",
        "a b",
        "別解",
        "2.3",
        "99999999999999999999999999999999",
    ];
    const EXTENSIONS: [&str; 7] = ["cpp", "py", "CPP", "cpp~", "txt", "", "py.swp"];
    let mut rng = Rng::new(0x5eed_0002);
    let mut accepted = 0;
    for _ in 0..20_000 {
        let mut file_name = (*rng.pick(&HEADS)).to_owned();
        for _ in 0..rng.below(3) {
            file_name.push_str(rng.pick(&SEPARATORS));
            file_name.push_str(rng.pick(&MIDDLES));
        }
        file_name.push_str(rng.pick(&SEPARATORS));
        file_name.push_str(rng.pick(&EXTENSIONS));
        let parsed = parse(&ROUND_TRIP_LABELS, &file_name);
        assert_eq!(
            parse(&ROUND_TRIP_LABELS, &file_name),
            parsed,
            "{file_name:?}"
        );
        if let Some(source) = parsed {
            accepted += 1;
            assert_round_trip(&source);
        }
    }
    assert!(
        accepted > 500,
        "the generator should produce sources: {accepted}"
    );
}

#[test]
fn random_directories_satisfy_the_generation_contract() {
    const LABEL_POOL: [&str; 8] = ["A", "A.2", "a.3", "B", "Ex", "1", "053", "B.x"];
    let mut rng = Rng::new(0x5eed_0003);
    for round in 0..2_000 {
        let mut labels: Vec<&str> = LABEL_POOL
            .iter()
            .copied()
            .filter(|_| rng.below(3) != 0)
            .collect();
        if labels.is_empty() {
            labels.push("A");
        }
        let entry_count = rng.below(10);
        let entries: Vec<String> = (0..entry_count)
            .map(|_| random_entry(&mut rng, &LABEL_POOL))
            .collect();
        let regular: Vec<&str> = entries
            .iter()
            .filter(|_| rng.below(4) != 0)
            .map(String::as_str)
            .collect();
        let others: Vec<&str> = entries
            .iter()
            .map(String::as_str)
            .filter(|entry| !regular.contains(entry))
            .collect();

        for &index in &labels {
            for language in Language::ALL {
                let context = format!(
                    "round {round}: labels {labels:?}, index {index:?}, {language:?}, \
                     regular {regular:?}, others {others:?}"
                );
                let result = next_in(&labels, index, language, &regular, &others)
                    .unwrap_or_else(|error| panic!("{error}: {context}"));
                check_generated(
                    &labels, index, language, &regular, &others, &result, &context,
                );

                let mut shuffled_labels = labels.clone();
                let mut shuffled_regular = regular.clone();
                let mut shuffled_others = others.clone();
                rng.shuffle(&mut shuffled_labels);
                rng.shuffle(&mut shuffled_regular);
                rng.shuffle(&mut shuffled_others);
                assert_eq!(
                    next_in(
                        &shuffled_labels,
                        index,
                        language,
                        &shuffled_regular,
                        &shuffled_others
                    )
                    .as_ref(),
                    Ok(&result),
                    "order changed the result: {context}"
                );
            }
        }
    }
}

fn random_entry(rng: &mut Rng, label_pool: &[&str]) -> String {
    let mut label = (*rng.pick(label_pool)).to_owned();
    if rng.below(5) == 0 {
        label = label.to_ascii_lowercase();
    }
    let middle = match rng.below(6) {
        0 | 1 => String::new(),
        2 | 3 => format!(".{}", 1 + rng.below(8)),
        4 => format!(".0{}", rng.below(3)),
        _ => format!(".{}", rng.pick(&["retry", "x", "1"])),
    };
    let extension = rng.pick(&["cpp", "cpp", "py", "py", "CPP", "cpp~", "txt"]);
    format!("{label}{middle}.{extension}")
}

/// Checks a generated name against an oracle that compares whole names with
/// `to_ascii_lowercase`, independently of the byte matching in the module.
fn check_generated(
    labels: &[&str],
    index: &str,
    language: Language,
    regular: &[&str],
    others: &[&str],
    result: &str,
    context: &str,
) {
    let extension = language.extension();
    let parsed = parse(labels, result).unwrap_or_else(|| panic!("{result:?}: {context}"));
    assert_eq!(parsed.index(), index, "{context}");
    assert_eq!(parsed.language(), language, "{context}");
    let number = match parsed.variant() {
        Primary => 1,
        Numbered(number) => number,
        Named(_) => panic!("generated a named source {result:?}: {context}"),
    };
    assert_round_trip_with(labels, &parsed);

    let taken = |candidate: &str| {
        let candidate = candidate.to_ascii_lowercase();
        regular
            .iter()
            .chain(others)
            .any(|entry| entry.to_ascii_lowercase() == candidate)
            || labels
                .iter()
                .filter(|label| **label != index)
                .any(|label| format!("{label}.{extension}").to_ascii_lowercase() == candidate)
    };
    assert!(!taken(result), "{result:?} is taken: {context}");

    let highest = regular
        .iter()
        .filter_map(|name| parse(labels, name))
        .filter(|source| source.index() == index && source.language() == language)
        .filter_map(|source| match source.variant() {
            Primary => Some(1),
            Numbered(number) => Some(number),
            Named(_) => None,
        })
        .max();
    let first = highest.map_or(1, |highest| highest + 1);
    assert!(
        number >= first,
        "{result:?} goes back below {first}: {context}"
    );
    for skipped in first..number {
        let candidate = if skipped == 1 {
            format!("{index}.{extension}")
        } else {
            numbered_name(index, skipped, extension)
        };
        assert!(taken(&candidate), "{candidate:?} was free: {context}");
    }
}

fn assert_round_trip_with(labels: &[&str], source: &SourceName) {
    let composed = compose_file_name(source.index(), source.variant(), source.language());
    assert_eq!(composed, source.file_name());
    assert_eq!(parse(labels, &composed).as_ref(), Some(source));
}

/// A small deterministic generator so the randomized tests need no new
/// dependency and fail reproducibly.

#[test]
fn the_primary_source_is_named_through_the_same_rules() {
    for labels in [&["A", "A.2"][..], &["A.2", "A"][..]] {
        let a = primary_source_name(labels.iter().copied(), "A", Cpp).unwrap();
        assert_eq!(a.file_name(), "A.cpp");
        assert_eq!(a.variant(), Primary);
        assert!(a.is_primary());
        // `A.2.cpp` belongs to the label `A.2`, never to `A` as source 2.
        let a2 = primary_source_name(labels.iter().copied(), "A.2", Python).unwrap();
        assert_eq!(a2.file_name(), "A.2.py");
        assert_eq!(a2.index(), "A.2");
        assert_eq!(Some(a2), parse(labels, "A.2.py"));
    }
    // Only labels of the metadata, compared exactly.
    assert!(primary_source_name(["A"], "A.2", Cpp).is_none());
    assert!(primary_source_name(["A"], "a", Cpp).is_none());
    assert!(primary_source_name(["A", ".."], "..", Cpp).is_none());
    assert!(!parse(&["A"], "A.2.cpp").unwrap().is_primary());
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.below(i + 1));
        }
    }
}
