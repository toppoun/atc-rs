//! Naming rules for multiple source files of one problem.
//!
//! A source file name is one of
//!
//! - `<index>.<extension>`: the primary source (`D.cpp`),
//! - `<index>.<name>.<extension>`: an alternate source, either numbered
//!   (`D.2.cpp`) or named (`D.retry.cpp`).
//!
//! `<index>` is a problem label taken verbatim from the Contest metadata and
//! `<extension>` is [`Language::extension`]. Matching is case-sensitive.
//!
//! This module is pure: it never touches the filesystem. Callers enumerate
//! directories, decide which entries are regular files, and create files with
//! the existing no-clobber operations. A name returned by
//! [`next_source_name`] is free only with respect to the names the caller
//! passed in; the creation step must still refuse to replace an entry that
//! appeared in the meantime.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fmt;

use crate::language::Language;
use crate::stress;
use crate::workspace;

#[cfg(test)]
mod tests;

/// Longest accepted alternate name (`retry` in `D.retry.cpp`), in bytes.
/// Accepted names are ASCII, so bytes and characters agree.
const MAX_ALTERNATE_NAME_LEN: usize = 32;

/// Most decimal digits a numbered source may have.
const MAX_NUMBER_DIGITS: usize = 32;

/// Largest representable source number: 32 nines.
const MAX_SOURCE_NUMBER: u128 = 10u128.pow(MAX_NUMBER_DIGITS as u32) - 1;

/// The primary source counts as number 1 when numbering alternates.
const PRIMARY_NUMBER: u128 = 1;

/// A file name that satisfies the naming rules for one known problem label.
///
/// Values exist only through [`parse_source_name`] and [`next_source_name`],
/// so every value holds a file name that parses back to the same problem,
/// language, and variant under the labels it was checked against. The file
/// name is the identity: the other accessors are views into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceName {
    file_name: String,
    index_len: usize,
    language: Language,
    variant: VariantKind,
}

/// The kind of source a [`SourceName`] names. `Named` borrows the alternate
/// name from the file name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceVariant<'a> {
    Primary,
    /// A number from 2 to 32 nines, written without leading zeros.
    Numbered(u128),
    /// Any other accepted alternate name, including `1`, `0`, and `02`.
    Named(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VariantKind {
    Primary,
    Numbered(u128),
    Named,
}

impl VariantKind {
    /// The number used for "highest number + 1". Named sources take no part.
    fn sequence_number(self) -> Option<u128> {
        match self {
            Self::Primary => Some(PRIMARY_NUMBER),
            Self::Numbered(number) => Some(number),
            Self::Named => None,
        }
    }
}

impl SourceName {
    /// The complete file name, for example `D.retry.cpp`.
    pub(crate) fn file_name(&self) -> &str {
        &self.file_name
    }

    /// The problem label, exactly as it appears in the Contest metadata.
    pub(crate) fn index(&self) -> &str {
        &self.file_name[..self.index_len]
    }

    /// The file name without the extension, for example `D.retry`. This is
    /// the `name` that `workspace::create_source_file` expects.
    pub(crate) fn stem(&self) -> &str {
        &self.file_name[..self.stem_len()]
    }

    pub(crate) fn language(&self) -> Language {
        self.language
    }

    pub(crate) fn variant(&self) -> SourceVariant<'_> {
        match self.variant {
            VariantKind::Primary => SourceVariant::Primary,
            VariantKind::Numbered(number) => SourceVariant::Numbered(number),
            VariantKind::Named => {
                SourceVariant::Named(&self.file_name[self.index_len + 1..self.stem_len()])
            }
        }
    }

    /// Whether this is the primary source `<index>.<extension>`.
    pub(crate) fn is_primary(&self) -> bool {
        self.variant == VariantKind::Primary
    }

    fn stem_len(&self) -> usize {
        self.file_name.len() - self.language.extension().len() - 1
    }
}

#[cfg(test)]
impl SourceName {
    /// The primary source of `index` checked against the single label `index`.
    pub(crate) fn primary_fixture(index: &str, language: Language) -> Self {
        primary_source_name([index], index, language).expect("fixture label must be valid")
    }

    /// `file_name` parsed under `labels`. Panics when it is not a source.
    pub(crate) fn fixture(labels: &[&str], file_name: &str) -> Self {
        parse_source_name(labels.iter().copied(), OsStr::new(file_name))
            .unwrap_or_else(|| panic!("{file_name:?} is not a source under {labels:?}"))
    }
}

/// Why [`next_source_name`] could not produce a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NextSourceNameError {
    /// The requested index is not one of the given labels, or is not a valid
    /// problem label.
    UnknownProblem,
    /// Every number up to the 32-digit limit that follows the highest
    /// existing number is taken.
    NumberExhausted,
    /// A composed name did not parse back to the requested problem, language,
    /// and variant. Valid labels never cause this; it guards the invariant
    /// instead of returning a name that the parser would read differently.
    InconsistentName,
}

impl fmt::Display for NextSourceNameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::UnknownProblem => "the problem is not in the contest metadata",
            Self::NumberExhausted => "no source number of up to 32 digits is available",
            Self::InconsistentName => "the generated source name does not satisfy the naming rules",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for NextSourceNameError {}

/// Reads `file_name` as a source of one of `labels`.
///
/// Returns `None` for anything that is not a source: names that are not
/// UTF-8 or not a safe single path component, unsupported extensions,
/// unknown labels, invalid alternate names, editor backups, Stress helpers,
/// and names that differ from a label only by ASCII case.
///
/// For a valid file name with a supported extension, the first rule that
/// applies decides, whatever the order of `labels`:
///
/// 1. The stem equals a label: the primary source of that label.
/// 2. The file name equals the Stress helper `<label>_gen.py` or
///    `<label>_brute.py` of a label: not a source.
/// 3. The stem is `<label>.<name>` split at its last period, with a valid
///    alternate name: an alternate source of that label.
/// 4. Otherwise: not a source.
///
/// With labels `A` and `A.2`, `A.2.cpp` is the primary source of `A.2`, not
/// source 2 of `A`, and `A.2_gen.py` is the generator of `A.2`, not the named
/// source `2_gen` of `A`. If `A.2_gen` is itself a label, `A.2_gen.py` is
/// its primary source.
pub(crate) fn parse_source_name<'l>(
    labels: impl IntoIterator<Item = &'l str>,
    file_name: &OsStr,
) -> Option<SourceName> {
    let file_name = file_name.to_str()?;
    let classification = classify(labels, file_name)?;
    Some(classification.into_source_name(file_name.to_owned()))
}

/// The primary source `<index>.<extension>` of `index`, read under `labels` like any other
/// name. `None` when `index` is not a valid label in `labels`.
///
/// Paths that keep running the primary source (the CLI, and the Cross-Contest Watch index
/// until it learns other names) name it with this instead of assembling a file name.
pub(crate) fn primary_source_name<'l>(
    labels: impl IntoIterator<Item = &'l str>,
    index: &str,
    language: Language,
) -> Option<SourceName> {
    let file_name = compose_file_name(index, SourceVariant::Primary, language);
    let source = classify(labels, &file_name)?.into_source_name(file_name);
    (source.index() == index && source.is_primary() && source.language() == language)
        .then_some(source)
}

/// Chooses the name of a new source of `index` in `language`.
///
/// - `labels`: every problem label of the Contest metadata.
/// - `sources`: the existing sources, normally the regular files of the
///   Contest directory that [`parse_source_name`] accepted. Each one is read
///   again under `labels`; only primary and numbered sources of the same
///   problem and language count.
/// - `reserved`: the name of every entry in the Contest directory, of any
///   type (regular files, directories, links, other entries, and names that
///   are not UTF-8). These are never generated, even with different ASCII
///   case.
///
/// Without a primary or numbered source the result is the primary source.
/// Otherwise it is the highest existing number plus one. Gaps are not
/// filled. A taken candidate moves to the next number. The primary source
/// name of every other label is treated as taken, whether or not it exists.
pub(crate) fn next_source_name<'l, 's, 'r, L, S, R>(
    labels: L,
    index: &str,
    language: Language,
    sources: S,
    reserved: R,
) -> Result<SourceName, NextSourceNameError>
where
    L: IntoIterator<Item = &'l str> + Clone,
    S: IntoIterator<Item = &'s SourceName>,
    R: IntoIterator<Item = &'r OsStr>,
{
    if !is_valid_label(index) || !labels.clone().into_iter().any(|label| label == index) {
        return Err(NextSourceNameError::UnknownProblem);
    }

    let highest = sources
        .into_iter()
        .filter_map(|source| {
            let classification = classify(labels.clone(), source.file_name())?;
            let same_target = classification.language == language
                && &source.file_name()[..classification.index_len] == index;
            same_target
                .then_some(classification.variant)?
                .sequence_number()
        })
        .max();

    let extension = language.extension();
    let mut taken = HashSet::new();
    for entry in reserved {
        if let Some(number) = colliding_entry_number(entry.as_encoded_bytes(), index, extension) {
            taken.insert(number);
        }
    }
    for label in labels.clone() {
        if label == index {
            continue;
        }
        // `<label>.<extension>` belongs to another problem even before it exists.
        if let Some(number) = colliding_stem_number(label.as_bytes(), index) {
            taken.insert(number);
        }
    }

    let mut number = match highest {
        None => PRIMARY_NUMBER,
        Some(highest) => highest
            .checked_add(1)
            .ok_or(NextSourceNameError::NumberExhausted)?,
    };
    // Each pass that does not return moves past one element of `taken`, so the
    // loop ends after at most `taken.len() + 1` passes or at the 32-digit limit.
    loop {
        if number > MAX_SOURCE_NUMBER {
            return Err(NextSourceNameError::NumberExhausted);
        }
        if !taken.contains(&number) {
            let variant = if number == PRIMARY_NUMBER {
                SourceVariant::Primary
            } else {
                SourceVariant::Numbered(number)
            };
            let file_name = compose_file_name(index, variant, language);
            let Some(classification) = classify(labels.clone(), &file_name) else {
                return Err(NextSourceNameError::InconsistentName);
            };
            let candidate = classification.into_source_name(file_name);
            if candidate.index() == index
                && candidate.language() == language
                && candidate.variant() == variant
            {
                return Ok(candidate);
            }
            // Another problem owns this name. Its label is already in
            // `taken`, so this is unreachable; skipping keeps it a collision.
        }
        number = number
            .checked_add(1)
            .ok_or(NextSourceNameError::NumberExhausted)?;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Classification {
    index_len: usize,
    language: Language,
    variant: VariantKind,
}

impl Classification {
    fn into_source_name(self, file_name: String) -> SourceName {
        SourceName {
            file_name,
            index_len: self.index_len,
            language: self.language,
            variant: self.variant,
        }
    }
}

/// The parsing rules of [`parse_source_name`] without the final copy of the
/// file name. The shared path checks it calls still allocate: see the M1
/// record in `docs/internal`.
fn classify<'l>(
    labels: impl IntoIterator<Item = &'l str>,
    file_name: &str,
) -> Option<Classification> {
    // The same check `workspace::source_file_path` applies to source names.
    workspace::validate_path_component(file_name, "source file name").ok()?;

    // The extension after the last period selects the language.
    let (stem, extension) = file_name.rsplit_once('.')?;
    let language = Language::ALL
        .into_iter()
        .find(|language| language.extension() == extension)?;

    // One pass over the labels records every match; the rules are applied in
    // order afterwards, so the order of `labels` never matters.
    let helper_owners = [
        file_name.strip_suffix(stress::GENERATOR_FILE_SUFFIX),
        file_name.strip_suffix(stress::BRUTE_FILE_SUFFIX),
    ];
    let alternate = stem.rsplit_once('.');
    let mut is_stress_helper = false;
    let mut alternate_owner_is_label = false;
    for label in labels {
        // Rule 1: an exact label match is the primary source and wins outright.
        if label == stem && is_valid_label(label) {
            return Some(Classification {
                index_len: stem.len(),
                language,
                variant: VariantKind::Primary,
            });
        }
        if helper_owners.contains(&Some(label)) && is_valid_label(label) {
            is_stress_helper = true;
        }
        if alternate.is_some_and(|(owner, _)| owner == label) && is_valid_label(label) {
            alternate_owner_is_label = true;
        }
    }

    // Rule 2: the Stress helpers of a label are never sources.
    if is_stress_helper {
        return None;
    }

    // Rules 3-4: the part before the last period must be a label and the rest
    // a valid alternate name.
    let (owner, name) = alternate.filter(|_| alternate_owner_is_label)?;
    let variant = classify_alternate_name(name)?;
    Some(Classification {
        index_len: owner.len(),
        language,
        variant,
    })
}

/// Labels follow the existing metadata rule; the caller's list is not trusted.
fn is_valid_label(label: &str) -> bool {
    workspace::validate_problem_index(label).is_ok()
}

fn classify_alternate_name(name: &str) -> Option<VariantKind> {
    if !is_valid_alternate_name(name) {
        return None;
    }
    Some(match parse_sequence_number(name.as_bytes()) {
        Some(number) => VariantKind::Numbered(number),
        None => VariantKind::Named,
    })
}

/// ASCII letters, digits, `_`, and `-`, 1 to 32 characters.
///
/// This is not `workspace::is_safe_atcoder_id`, although the characters
/// match: that rule describes AtCoder identifiers and may change for them.
/// The whole file name already passed the shared path component check.
fn is_valid_alternate_name(name: &str) -> bool {
    (1..=MAX_ALTERNATE_NAME_LEN).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// A canonical source number: ASCII digits, no leading zero, at most 32
/// digits, and at least 2.
fn parse_sequence_number(digits: &[u8]) -> Option<u128> {
    if digits.is_empty()
        || digits.len() > MAX_NUMBER_DIGITS
        || digits[0] == b'0'
        || !digits.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let number = digits.iter().try_fold(0u128, |number, digit| {
        number
            .checked_mul(10)?
            .checked_add(u128::from(digit - b'0'))
    })?;
    (number >= 2).then_some(number)
}

/// Builds the file name for `variant`. `classify` is its inverse for the
/// names this module produces.
fn compose_file_name(index: &str, variant: SourceVariant<'_>, language: Language) -> String {
    let extension = language.extension();
    match variant {
        SourceVariant::Primary => format!("{index}.{extension}"),
        SourceVariant::Numbered(number) => format!("{index}.{number}.{extension}"),
        SourceVariant::Named(name) => format!("{index}.{name}.{extension}"),
    }
}

/// The number whose generated name equals `entry` ignoring ASCII case.
fn colliding_entry_number(entry: &[u8], index: &str, extension: &str) -> Option<u128> {
    let stem = strip_suffix_ignore_ascii_case(entry, extension.as_bytes())?;
    colliding_stem_number(stem.strip_suffix(b".")?, index)
}

/// The number whose generated stem equals `stem` ignoring ASCII case:
/// `<index>` is the primary source, `<index>.<number>` a numbered source.
fn colliding_stem_number(stem: &[u8], index: &str) -> Option<u128> {
    let rest = strip_prefix_ignore_ascii_case(stem, index.as_bytes())?;
    if rest.is_empty() {
        return Some(PRIMARY_NUMBER);
    }
    parse_sequence_number(rest.strip_prefix(b".")?)
}

fn strip_prefix_ignore_ascii_case<'a>(value: &'a [u8], prefix: &[u8]) -> Option<&'a [u8]> {
    if value.len() < prefix.len() {
        return None;
    }
    let (head, rest) = value.split_at(prefix.len());
    head.eq_ignore_ascii_case(prefix).then_some(rest)
}

fn strip_suffix_ignore_ascii_case<'a>(value: &'a [u8], suffix: &[u8]) -> Option<&'a [u8]> {
    let split = value.len().checked_sub(suffix.len())?;
    let (rest, tail) = value.split_at(split);
    tail.eq_ignore_ascii_case(suffix).then_some(rest)
}
