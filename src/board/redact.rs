//! Redaction of secrets and personal data before anything leaves the board.
//!
//! Started as a port of agent-board `privacy.py`; the rules were then tightened so
//! ordinary prose ("token count", "the password field", dates, version numbers,
//! commit hashes) is left alone. A value is masked only when it LOOKS like a secret:
//! a known token prefix, a PEM block, a JWT, credentials inside a URL, a
//! `key=value` / `--key value` / `key: value` assignment whose value is not an
//! obvious placeholder or code expression, a long high-entropy string, an email
//! address or a phone number.
//!
//! The marker is the language-neutral `[REDACTED]`; the UI renders it as a
//! localized "hidden" chip.
//!
//! Always redact the COMPLETE value before shortening it: a cut-off secret
//! must never evade masking.

use fancy_regex::{Captures, Regex, RegexBuilder};
use std::sync::{
    LazyLock,
    atomic::{AtomicBool, Ordering},
};

pub const MASK: &str = "[REDACTED]";

/// `privacy.redactSecrets`. When off, only terminal control sequences are stripped.
static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn build(pattern: &str) -> Regex {
    RegexBuilder::new(pattern)
        .backtrack_limit(50_000_000)
        .build()
        .expect("static redaction pattern")
}

static ANSI: LazyLock<Regex> =
    // The last one selects a character set: `tput sgr0` ends a colour with `ESC ( B`.
    LazyLock::new(|| {
        build(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[()][0-9A-Z])")
    });
static CONTROL: LazyLock<Regex> = LazyLock::new(|| build(r"[\x00-\x08\x0b-\x1f\x7f-\x{9f}]"));
static PEM: LazyLock<Regex> = LazyLock::new(|| {
    build(concat!(
        r"(?s)-----BEGIN (?P<label>(?:[A-Z0-9]+ )*",
        r"(?:PRIVATE KEY|PUBLIC KEY|CERTIFICATE|CERTIFICATE REQUEST|KEY BLOCK))-----",
        r".*?(?:-----END \k<label>-----|\z)",
    ))
});

/// Names that announce a secret. The keyword must END the key (`OPENAI_API_KEY`,
/// `"private_key"`, `id_token`), so `token_count` or `password_field` do not qualify.
const SECRET_KEY: &str = concat!(
    r"(?:[\w-]*(?:api[_-]?key|access[_-]?key|secret[_-]?key|private[_-]?key|token|secret",
    r"|password|passwd|passphrase|pwd|credentials?)|비밀번호|암호)",
);
const QUOTED_OR_BARE: &str =
    r#"(?P<val>"(?:\\.|[^"\\])*(?:"|\z)|'(?:\\.|[^'\\])*(?:'|\z)|[^\s,;}]+)"#;

/// `key=value`, `key: value`, `"key": "value"`. A separator is REQUIRED: plain prose
/// such as "token count" never matches.
static KEY_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    build(&format!(
        r#"(?i)(?P<pre>["']?(?P<key>{SECRET_KEY})["']?(?P<sep>[ \t]*[:=][ \t]*)){QUOTED_OR_BARE}"#
    ))
});
/// Command line options: `--token VALUE`, `--api-key VALUE`.
static OPTION: LazyLock<Regex> = LazyLock::new(|| {
    build(concat!(
        r"(?i)(?P<pre>--[\w-]*(?:api[_-]?key|access[_-]?key|token|secret|password|passwd",
        r#"|passphrase|pwd)[ \t]+)(?P<val>"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s,;}]+)"#,
    ))
});
static AUTH_SCHEME: LazyLock<Regex> = LazyLock::new(|| {
    build(concat!(
        r#"(?i)(?P<hdr>authorization["']?[ \t]*[:=][ \t]*["']?)?\b(?P<scheme>Bearer|Basic)[ \t]+"#,
        r"(?P<val>[A-Za-z0-9._~+/=-]+)",
    ))
});
/// `"Cookie": "a=b"` in a JSON header object: a quoted value ends at its closing
/// quote so the next header survives. Only after a quoted key.
static COOKIE_JSON: LazyLock<Regex> = LazyLock::new(|| {
    build(concat!(
        r#"(?i)\b(?P<pre>(?:set-)?cookie["'][ \t]*:[ \t]*)"#,
        r#"(?P<val>"(?:\\.|[^"\\\r\n])*"?|'(?:\\.|[^'\\\r\n])*'?|[^\r\n]+)"#,
    ))
});
/// `Cookie: a=b` in a header dump: the whole rest of the line, even when it starts
/// with a quote (`Cookie: "k"=1; sid=…` holds more than its first quoted part).
static COOKIE: LazyLock<Regex> =
    LazyLock::new(|| build(r#"(?i)\b(?P<pre>(?:set-)?cookie[ \t]*:[ \t]*)(?P<val>[^\r\n]+)"#));
static KNOWN_TOKENS: LazyLock<Regex> = LazyLock::new(|| {
    build(concat!(
        r"\b(?:sk-[A-Za-z0-9_-]{16,}|(?:sk|rk|pk)_(?:live|test)_[A-Za-z0-9]{10,}",
        r"|gh[pousr]_[A-Za-z0-9_]{10,}|github_pat_[A-Za-z0-9_]{10,}|glpat-[A-Za-z0-9_-]{16,}",
        r"|xox[baprse]-[A-Za-z0-9-]{6,}|(?:AKIA|ASIA)[A-Z0-9]{16}\b|AIza[A-Za-z0-9_-]{20,}",
        r"|ya29\.[A-Za-z0-9_-]{20,}|hf_[A-Za-z0-9]{20,}|npm_[A-Za-z0-9]{20,}",
        r"|eyJ[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,})",
    ))
});
/// Candidates for the entropy check: maximal runs (the match is greedy, so it always
/// covers a whole run). `/` is not part of the run, so path segments are judged one by one.
static LONG_RUN: LazyLock<Regex> = LazyLock::new(|| build(r"[A-Za-z0-9+=_-]{32,}"));
static URL_PASSWORD: LazyLock<Regex> =
    LazyLock::new(|| build(r"(?P<pre>://[^\s/:@]+:)[^\s/@]+(?P<post>@)"));
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    build(r"(?i)(?P<local>[A-Z0-9._%+-]+)@[A-Z0-9-]+(?:\.[A-Z0-9-]+)*\.[A-Z]{2,}(?![A-Z0-9_])")
});

/// The patterns above with a `\b` or a look-ahead run in the backtracking engine, a
/// hundred times slower than the others. Each has a plain "shape" here: a part of it
/// that every text it would change holds. A text without the shape skips the pass.
fn shape(pattern: &str) -> regex::Regex {
    regex::Regex::new(pattern).expect("static redaction shape")
}

/// `authorization`, or a scheme with a value that `credential_like` can accept: one with
/// a digit or a mark, or of 20 bytes. The long s and the Kelvin sign match s and k, but
/// take more bytes.
static AUTH_SHAPE: LazyLock<regex::Regex> = LazyLock::new(|| {
    shape(concat!(
        r"(?i)authorization|(?:bearer|basic)[ \t]+",
        r"[A-Z-]*(?:[0-9._~+/=\x{17f}\x{212a}]|[A-Z-]{20})",
    ))
});
static COOKIE_SHAPE: LazyLock<regex::Regex> = LazyLock::new(|| shape(r#"(?i)cookie["']?[ \t]*:"#));
/// The start of each token up to its shortest length. Of a JWT only `eyJ`: a long run
/// of them can make the engine give up, and then everything is masked.
static TOKEN_SHAPE: LazyLock<regex::Regex> = LazyLock::new(|| {
    shape(concat!(
        r"sk-[A-Za-z0-9_-]{16}|[srp]k_(?:live|test)_[A-Za-z0-9]{10}",
        r"|gh[pousr]_[A-Za-z0-9_]{10}|github_pat_[A-Za-z0-9_]{10}|glpat-[A-Za-z0-9_-]{16}",
        r"|xox[baprse]-[A-Za-z0-9-]{6}|(?:AKIA|ASIA)[A-Z0-9]{16}|AIza[A-Za-z0-9_-]{20}",
        r"|ya29\.[A-Za-z0-9_-]{20}|hf_[A-Za-z0-9]{20}|npm_[A-Za-z0-9]{20}|eyJ",
    ))
});
static EMAIL_SHAPE: LazyLock<regex::Regex> =
    LazyLock::new(|| shape(r"(?i)[A-Z0-9._%+-]@[A-Z0-9-][A-Z0-9.-]*\.[A-Z]{2}"));

/// Up to this length a text without the shape can not make the engine give up either:
/// the work of the pass grows with the length, far below `backtrack_limit`.
const SHAPE_LIMIT: usize = 512 * 1024;

fn may_match(shape: &regex::Regex, text: &str) -> bool {
    text.len() > SHAPE_LIMIT || shape.is_match(text)
}

/// The e-mail pass tries every start inside a word, so its work also grows with the
/// longest word.
fn may_hold_email(text: &str) -> bool {
    if !text.contains('@') {
        return false;
    }
    let longest = text.split_ascii_whitespace().map(str::len).max();
    text.len().saturating_mul(longest.unwrap_or(0)) > 8_000_000 || may_match(&EMAIL_SHAPE, text)
}

/// Recognizable phone shapes only: `+CC ...`, Korean `0NN-NNNN-NNNN` / `01N########`,
/// and `(NNN) NNN-NNNN`. Dates, IP addresses and plain numbers do not match. The
/// characters around the number are captured (`pre` / `post`) instead of using
/// look-around, and are put back unchanged.
static PHONE: LazyLock<Regex> = LazyLock::new(|| {
    build(concat!(
        // ASCII classes on purpose: Korean particles attach directly ("010-…로 연락").
        r"(?P<pre>^|[^A-Za-z0-9_.+-])(?P<num>\+\d{1,3}(?:[ .-]?\(?\d{1,4}\)?){2,5}",
        r"|0\d{1,2}[ .-]\d{3,4}[ .-]\d{4}|01[016789]\d{7,8}|\(?\d{3}\)?[ .-]\d{3}[ .-]\d{4})",
        r"(?P<post>$|[^A-Za-z0-9_-])",
    ))
});
/// Values that are code, not data: `self.token`, `tokens[0]`, `load_secret(x)`, `&str`, `String`.
static CODE_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    build(concat!(
        r"^(?:[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)+|[A-Za-z_][\w.]*[\[(<].*|[&*!]\S*",
        r"|(?:str|String|string|bool|boolean|number|any|unknown|bytes|[ui](?:8|16|32|64|size)|f(?:32|64)|SecretStr)[;)]?)$",
    ))
});

/// Words that start an expression: in `token = await fetch()` the value is code.
const CODE_KEYWORDS: &[&str] = &[
    "await", "new", "yield", "typeof", "async", "lambda", "match",
];

/// Values that stand in for a secret without being one.
const PLACEHOLDERS: &[&str] = &[
    "true",
    "false",
    "null",
    "none",
    "nil",
    "undefined",
    "required",
    "optional",
    "yes",
    "no",
    "on",
    "off",
    "empty",
    "missing",
    "invalid",
    "expired",
    "valid",
    "ok",
    "unset",
    "set",
    "redacted",
    "hidden",
    "masked",
    "changed",
    "updated",
    "rotated",
    "revoked",
    "option",
    "options",
    "flag",
    "flags",
    "argument",
    "arg",
    "parameter",
    "value",
    "values",
    "field",
    "fields",
    "is",
    "are",
    "was",
    "to",
    "and",
    "or",
    "for",
    "the",
    "a",
    "an",
    "in",
    "of",
    "from",
    "with",
    "if",
    "when",
    "must",
    "should",
    "will",
    "can",
    "not",
    "here",
    "there",
];

fn is_placeholder(value: &str) -> bool {
    let trimmed = value.trim().trim_end_matches(['.', ',', ')', ':']);
    if trimmed.is_empty() || trimmed == MASK {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if PLACEHOLDERS.contains(&lower.as_str()) {
        return true;
    }
    let first = trimmed.chars().next().unwrap_or(' ');
    if matches!(first, '$' | '%' | '<' | '{' | '[') {
        return true; // $VAR, %VAR%, <your-key>, {{ template }}, [REDACTED]
    }
    if trimmed.chars().all(|c| c == first)
        || lower
            .chars()
            .all(|c| matches!(c, '*' | 'x' | '.' | '…' | '-'))
    {
        return true; // ******, xxxx, ...
    }
    lower.starts_with("your") || lower.contains("example") || lower.contains("placeholder")
}

fn looks_like_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    value.starts_with('/')
        || value.starts_with("~/")
        || value.starts_with("./")
        || (bytes.len() > 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'))
}

/// Long enough and mixed enough that it is not a word.
fn strong_value(value: &str) -> bool {
    let has_digit = value.chars().any(|c| c.is_ascii_digit());
    let has_alpha = value.chars().any(char::is_alphabetic);
    (value.chars().count() >= 8 && has_digit && has_alpha) || value.chars().count() >= 20
}

/// Is the rest of the line empty (or a closing delimiter)? `password: hunter2` at the
/// end of a line is an assignment; "password: please try again" is a sentence.
fn ends_statement(rest: &str) -> bool {
    let rest = rest.trim_start_matches([' ', '\t']);
    rest.is_empty() || rest.starts_with(['\r', '\n', ',', ';', '}', ')', ']', '"', '\''])
}

fn shannon_bits(value: &str) -> f64 {
    let mut counts = [0usize; 256];
    let bytes = value.as_bytes();
    for b in bytes {
        counts[*b as usize] += 1;
    }
    let len = bytes.len() as f64;
    counts
        .iter()
        .filter(|c| **c > 0)
        .map(|c| {
            let p = *c as f64 / len;
            -p * p.log2()
        })
        .sum()
}

/// A 32+ character run that mixes cases and digits with high entropy. Hex digests,
/// UUIDs and long identifiers stay below the threshold.
fn high_entropy(value: &str) -> bool {
    let digits = value.chars().filter(char::is_ascii_digit).count();
    let has_lower = value.chars().any(|c| c.is_ascii_lowercase());
    let has_upper = value.chars().any(|c| c.is_ascii_uppercase());
    digits >= 2 && has_lower && has_upper && shannon_bits(value) >= 4.3
}

fn credential_like(value: &str) -> bool {
    let value = value.trim_end_matches(['.', ',']);
    let has_upper = value.chars().any(|c| c.is_ascii_uppercase());
    let has_lower = value.chars().any(|c| c.is_ascii_lowercase());
    value.len() >= 8
        && (value.chars().any(|c| c.is_ascii_digit())
            || value.contains(['.', '_', '=', '+', '/', '~'])
            || (has_upper && has_lower && value.len() >= 20))
}

fn group<'a>(caps: &'a Captures, name: &str) -> &'a str {
    caps.name(name).map(|m| m.as_str()).unwrap_or("")
}

fn strip_quotes(value: &str) -> Option<&str> {
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let inner = &value[1..];
    Some(inner.strip_suffix(quote).unwrap_or(inner))
}

/// Decide whether the value of a `key<sep>value` match is a secret.
fn assigned_secret(key: &str, sep: &str, value: &str, rest: &str) -> bool {
    if let Some(inner) = strip_quotes(value) {
        return !is_placeholder(inner);
    }
    if value.chars().count() < 3 || is_placeholder(value) {
        return false;
    }
    let key = key.to_ascii_lowercase();
    if key.ends_with("pwd") && looks_like_path(value) {
        return false; // PWD=/home/me is the working directory
    }
    let spaced = sep.len() > 1;
    if sep.contains('=') {
        if spaced
            && (CODE_VALUE.is_match(value).unwrap_or(false)
                || (CODE_KEYWORDS.contains(&value) && !ends_statement(rest)))
        {
            return false; // `token = tokens[0]`, `secret = load_secret()`, `token = await get()`
        }
        // `next_token=5` is a counter, not a credential.
        let counter =
            key.ends_with("token") && value.len() < 12 && value.chars().all(|c| c.is_ascii_digit());
        return !counter;
    }
    // `key: value`
    if CODE_VALUE.is_match(value).unwrap_or(false) {
        return false; // `password: String,`
    }
    strong_value(value) || ends_statement(rest)
}

/// Replace matches. `decide` returns the replacement, or `None` to keep the match as is.
/// With `preserve_lines`, line breaks swallowed by a match are re-emitted as blank lines
/// so callers can keep mapping lines to byte offsets. If the regex engine gives up
/// (backtrack limit), fail closed and mask everything.
fn sub<F>(re: &Regex, text: &str, preserve_lines: bool, decide: F) -> String
where
    F: Fn(&Captures, &str) -> Option<String>,
{
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in re.captures_iter(text) {
        let Ok(caps) = caps else {
            let mut masked = MASK.to_owned();
            if preserve_lines {
                masked.push_str(&"\n".repeat(text.matches('\n').count()));
            }
            return masked;
        };
        let Some(whole) = caps.get(0) else { continue };
        let Some(mut safe) = decide(&caps, &text[whole.end()..]) else {
            continue;
        };
        out.push_str(&text[last..whole.start()]);
        if preserve_lines {
            let removed = whole.as_str().matches('\n').count();
            let kept = safe.matches('\n').count();
            if removed > kept {
                safe.push_str(&"\n".repeat(removed - kept));
            }
        }
        out.push_str(&safe);
        last = whole.end();
    }
    out.push_str(&text[last..]);
    out
}

fn plain_with(text: &str, preserve_lines: bool) -> String {
    let without_ansi = sub(&ANSI, text, preserve_lines, |_, _| Some(String::new()));
    sub(&CONTROL, &without_ansi, false, |_, _| Some(String::new()))
}

fn redact_with(text: &str, preserve_lines: bool) -> String {
    redact_passes(text, preserve_lines, true)
}

/// `by_shape` off runs the slow passes on every text, for the test that compares.
fn redact_passes(text: &str, preserve_lines: bool, by_shape: bool) -> String {
    let mut text = plain_with(text, preserve_lines);
    // Each pass is skipped when a cheap test shows it can not match.
    if text.contains("-----BEGIN ") {
        text = sub(&PEM, &text, preserve_lines, |_, _| Some(MASK.to_owned()));
    }
    if text.contains([':', '=']) {
        text = sub(&KEY_VALUE, &text, preserve_lines, |c, rest| {
            assigned_secret(group(c, "key"), group(c, "sep"), group(c, "val"), rest)
                .then(|| format!("{}{MASK}", group(c, "pre")))
        });
    }
    if text.contains("--") {
        text = sub(&OPTION, &text, preserve_lines, |c, _| {
            let value = group(c, "val");
            let bare = strip_quotes(value).unwrap_or(value);
            (bare.chars().count() >= 3 && !bare.starts_with('-') && !is_placeholder(bare))
                .then(|| format!("{}{MASK}", group(c, "pre")))
        });
    }
    if !by_shape || may_match(&AUTH_SHAPE, &text) {
        text = sub(&AUTH_SCHEME, &text, preserve_lines, |c, _| {
            let header = group(c, "hdr");
            (!header.is_empty() || credential_like(group(c, "val")))
                .then(|| format!("{header}{} {MASK}", group(c, "scheme")))
        });
    }
    for cookie in [&COOKIE_JSON, &COOKIE] {
        if by_shape && !may_match(&COOKIE_SHAPE, &text) {
            break;
        }
        text = sub(cookie, &text, preserve_lines, |c, _| {
            let value = group(c, "val");
            let (quote, bare) = match strip_quotes(value) {
                Some(inner) => (&value[..1], inner),
                None => ("", value),
            };
            (!is_placeholder(bare)).then(|| format!("{}{quote}{MASK}{quote}", group(c, "pre")))
        });
    }
    if !by_shape || may_match(&TOKEN_SHAPE, &text) {
        text = sub(&KNOWN_TOKENS, &text, preserve_lines, |_, _| {
            Some(MASK.to_owned())
        });
    }
    if text.contains("://") {
        text = sub(&URL_PASSWORD, &text, preserve_lines, |c, _| {
            Some(format!("{}{MASK}{}", group(c, "pre"), group(c, "post")))
        });
    }
    text = sub(&LONG_RUN, &text, preserve_lines, |c, _| {
        high_entropy(c.get(0).map(|m| m.as_str()).unwrap_or("")).then(|| MASK.to_owned())
    });
    if may_hold_email(&text) || (!by_shape && text.contains('@')) {
        text = sub(&EMAIL, &text, preserve_lines, |c, rest| {
            // `git@github.com:org/repo.git` is a remote, not somebody's mailbox.
            let scp_remote = group(c, "local").eq_ignore_ascii_case("git")
                && rest
                    .strip_prefix(':')
                    .is_some_and(|r| r.chars().next().is_some_and(|ch| !ch.is_whitespace()));
            (!scp_remote).then(|| MASK.to_owned())
        });
    }
    // Two rounds: a match consumes the character after the number, which is also the
    // character the next number needs in front of it ("010-… 010-…").
    for _ in 0..2 {
        if !text.bytes().any(|b| b.is_ascii_digit()) {
            break;
        }
        text = sub(&PHONE, &text, preserve_lines, |c, _| {
            let num = group(c, "num");
            let digits = num.chars().filter(char::is_ascii_digit).count();
            // `+1733400000` opening a line is a diff's added number, not a phone.
            let diff_line = matches!(group(c, "pre"), "" | "\n" | "\r")
                && num
                    .strip_prefix('+')
                    .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
            ((9..=15).contains(&digits) && !diff_line)
                .then(|| format!("{}{MASK}{}", group(c, "pre"), group(c, "post")))
        });
    }
    text
}

/// Strip ANSI escape sequences and control characters (keeps `\t` and `\n`).
pub fn plain(text: &str) -> String {
    plain_with(text, false)
}

/// Mask secrets and personal data in `text` (or only strip control sequences when the
/// user turned `privacy.redactSecrets` off).
pub fn redact(text: &str) -> String {
    if is_enabled() {
        redact_with(text, false)
    } else {
        plain_with(text, false)
    }
}

/// Exports and phone messages also honour independent email masking.
pub(crate) fn mask_emails(text: &str) -> String {
    sub(&EMAIL, text, false, |_, _| Some(MASK.to_owned()))
}

/// Apply the delivery settings to a copy, even if it was recorded under other settings.
pub(crate) fn phone_text(text: &mut String, privacy: crate::settings::PrivacySettings) {
    if privacy.redact_secrets {
        *text = redact_always(text);
    }
    if privacy.mask && text.contains('@') {
        *text = mask_emails(text);
    }
}

/// Mask regardless of the user setting. Used for anything written to the log file.
pub fn redact_always(text: &str) -> String {
    redact_with(text, false)
}

/// Like [`redact`], but the result has exactly as many `\n` as the input.
pub fn redact_preserving_lines(text: &str) -> String {
    if is_enabled() {
        redact_with(text, true)
    } else {
        plain_with(text, true)
    }
}

/// Redact, then shorten to `limit` characters (with an ellipsis).
pub fn summary(text: &str, limit: usize) -> String {
    let safe = redact(text);
    let safe = safe.trim();
    if safe.chars().count() <= limit {
        return safe.to_owned();
    }
    let mut cut: String = safe.chars().take(limit.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// First line of a redacted, shortened value: the usual "card text" form.
pub fn summary_line(text: &str) -> String {
    summary(text, 80).lines().next().unwrap_or("").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Skipping a pass by its shape must not change one byte of any text.
    #[test]
    fn skipping_passes_by_shape_changes_nothing() {
        let same = |text: &str| {
            for lines in [false, true] {
                let (new, old) = (
                    redact_passes(text, lines, true),
                    redact_passes(text, lines, false),
                );
                assert!(
                    new == old,
                    "{:?}",
                    text.chars().take(300).collect::<String>()
                );
            }
        };
        let secrets = [
            "sk-proj-abcdef0123456789",
            "rk_test_abcdefghij",
            "pk_live_abcdefghij",
            "ghp_abcdefghij",
            "github_pat_11SYNTHETIC0abcdefghij",
            concat!("glpat", "-SyntheticSynthetic01"),
            "xoxb-123-abc",
            concat!("AKIA", "ABCDEFGHIJKLMNOP"),
            "AIzaSyntheticSyntheticSynthetic01",
            "ya29.SyntheticSyntheticSynthetic",
            "hf_SyntheticSynthetic0123",
            "npm_SyntheticSynthetic0123",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJzeW50aGV0aWMifQ.c2lnbmF0dXJl",
            "test.person@example.com",
            "git@github.com:synthetic/repo.git",
            "react@18.3.1",
            "@@ -1,2 +3,4 @@",
            "010-1234-5678",
            "+82 10-1234-5678",
            "01012345678",
            "password=hunter2",
            "\"api_key\": \"super private\"",
            "--token abcdef",
            "비밀번호: secret",
            "https://user:secret@example.test/path",
            "Bearer abc.def.ghi",
            "Bearer abcdefgh1",
            "Bearer AbcdefghijklmnopqrsT",
            "Bearer tokens are sent",
            "Basic usage",
            "Basic aaaaKſKſB",
            "Ba\u{17f}ic abcdefgh1",
            "Authorization: Basic c3ludGhldGljOnZhbHVl",
            "authorization = 'bearer x'",
            "Cookie: session=synthetic; theme=dark",
            "Set-Coo\u{212a}ie : a=synthetic",
            "\u{17f}et-cookie\"\t: 'sid=0123456789abcdef'",
            r#"{"Cookie": "sid=0123456789abcdef0123", "Accept": "*/*"}"#,
            "-----BEGIN PRIVATE KEY-----\nSYNTHETIC\n-----END PRIVATE KEY-----",
        ];
        let around = [
            ("", ""),
            ("Some prose before ", " and some after."),
            ("세션을", "으로 보냅니다"),
            ("鍵は", "に送ってください"),
            ("x", "y"),
            ("_", "_"),
            ("line\n", "\nline"),
            ("\"", "\","),
            ("\x1b[31m", "\x1b[0m"),
            ("\u{212a}", "\u{17f}"),
        ];
        for secret in secrets {
            let swapped: String = secret
                .chars()
                .map(|c| match c {
                    'k' | 'K' => '\u{212a}',
                    's' | 'S' => '\u{17f}',
                    c => c,
                })
                .collect();
            for secret in [
                secret.to_owned(),
                secret.to_uppercase(),
                secret.to_lowercase(),
                swapped,
            ] {
                for (before, after) in around {
                    same(&format!("{before}{secret}{after}"));
                }
                // Cut off anywhere, and broken by a line break or a colour there.
                for (at, _) in secret.char_indices() {
                    let (head, tail) = secret.split_at(at);
                    same(head);
                    same(&format!("{head}\n{tail}"));
                    same(&format!("{head}\x1b[1m{tail}"));
                }
            }
        }

        let pieces = [
            "Bearer",
            "basic",
            "bearer",
            "authorization",
            "cookie",
            "set-",
            "sk-",
            "sk_live_",
            "ghp_",
            "eyJ",
            "AKIA",
            "xoxb-",
            "npm_",
            "hf_",
            "ya29.",
            "@",
            ".",
            "-",
            "_",
            ":",
            "=",
            "\"",
            "'",
            " ",
            " ",
            "\t",
            "\n",
            "\r",
            "a",
            "Z",
            "7",
            "abcdefgh",
            "ABCDEFGHIJ0123456789",
            "\u{212a}",
            "\u{17f}",
            "가",
            "に",
            "\x1b[0m",
            "\x07",
            "/",
            "+",
            ";",
            ",",
            "com",
        ];
        let mut seed = 0x5eed_u64;
        let mut next = |below: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % below
        };
        for _ in 0..4_000 {
            let text: String = (0..1 + next(24))
                .map(|_| pieces[next(pieces.len())])
                .collect();
            same(&text);
        }
    }

    #[test]
    fn long_texts_keep_their_result_and_reach_the_engine_that_can_give_up() {
        let same = |text: &str| {
            let new = redact_passes(text, false, true);
            assert!(new == redact_passes(text, false, false));
            new
        };
        let prose = "The session 세션 shows task-list items. ".repeat(500);
        assert_eq!(same(&prose), prose);
        let secret = same(&format!("{prose}Cookie: sid=synthetic\n{prose}"));
        assert!(!secret.contains("sid="));
        // Texts the engine can give up on still reach it, though nothing in them matches:
        // it then masks everything.
        assert!(may_hold_email(&format!("@ {}", "a".repeat(12_000))));
        assert!(may_match(&TOKEN_SHAPE, &"eyJabcd-".repeat(5_000)));
        assert!(may_match(&COOKIE_SHAPE, &"a ".repeat(SHAPE_LIMIT)));
    }

    #[test]
    fn email_before_korean_and_japanese_particles() {
        for suffix in ["으로 보내주세요", "に送ってください"] {
            let text = format!("alice@example.com{suffix}");
            let expected = format!("{MASK}{suffix}");
            assert_eq!(mask_emails(&text), expected);
            assert_eq!(redact_always(&text), expected);
        }
    }

    // Ported from agent-board tests/test_data.py::test_redaction
    #[test]
    fn masks_every_secret_shape() {
        let secrets = [
            "sk-proj-abcdef0123456789",
            "ghp_abcdefghij",
            "xoxb-123-abc",
            concat!("AKIA", "ABCDEFGHIJKLMNOP"),
            "test.person@example.com",
            "010-1234-5678",
            "+82 10 1234 5678",
            "+82 10-1234-5678\n",
            "call +821012345678",
            "01012345678",
            "password=hunter2",
            "\"api_key\": \"super private\"",
            "--token abcdef",
            "Bearer abc.def.ghi",
            "비밀번호: secret",
            "OPENAI_API_KEY=abcxyz",
            "https://user:secret@example.test/path",
            "AWS_SECRET_ACCESS_KEY=abcxyz",
            "\"private_key\": \"secret\"",
        ];
        for secret in secrets {
            let result = redact_always(secret);
            assert!(result.contains(MASK), "not masked: {secret} -> {result}");
            for exposed in [
                "hunter2",
                "abcdef",
                "super private",
                "abc.def.ghi",
                "secret",
                "abcxyz",
                "12345678",
            ] {
                assert!(
                    !result.contains(exposed),
                    "{exposed} leaked from {secret}: {result}"
                );
            }
        }
    }

    #[test]
    fn masks_additional_token_families() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJzeW50aGV0aWMifQ.c2lnbmF0dXJl";
        for secret in [
            "github_pat_11SYNTHETIC0abcdefghij",
            "AIzaSyntheticSyntheticSynthetic01",
            concat!("glpat", "-SyntheticSynthetic01"),
            "sk_live_Synthetic0123456789",
            jwt,
            "Authorization: Basic c3ludGhldGljOnZhbHVl",
            "Cookie: session=synthetic; theme=dark",
            "x-api-key: synthetic-value-1",
        ] {
            let result = redact_always(secret);
            assert!(result.contains(MASK), "{secret} -> {result}");
        }
        assert!(!redact_always(jwt).contains("eyJ"));
        // A JSON header object: the quote after the key used to stop the match,
        // and a lowercase hex session id is not caught by any other rule.
        assert_eq!(
            redact_always(r#"{"Cookie": "sid=0123456789abcdef0123", "Accept": "*/*"}"#),
            r#"{"Cookie": "[REDACTED]", "Accept": "*/*"}"#
        );
        assert_eq!(
            redact_always(r#"{'set-cookie':'sid=0123456789abcdef; Path=/'}"#),
            r#"{'set-cookie':'[REDACTED]'}"#
        );
        assert_eq!(redact_always(r#""Cookie": """#), r#""Cookie": """#);
        // A header whose value starts with a quote is masked to its end.
        let header = redact_always("Cookie: \"k\"=1; second=0123456789abcdef0123");
        assert!(!header.contains("0123456789abcdef"), "{header}");
        assert_eq!(
            redact_always("Authorization: Basic c3ludGhldGljOnZhbHVl"),
            "Authorization: Basic [REDACTED]"
        );
        assert_eq!(
            redact_always("postgres://svc:synthetic-pass@localhost:5432/app"),
            "postgres://svc:[REDACTED]@localhost:5432/app"
        );
        // URL credentials are handled before the email rule, so the host stays readable.
        assert_eq!(
            redact_always("postgres://svc:synthetic-pass@db.internal:5432/app"),
            "postgres://svc:[REDACTED]@db.internal:5432/app"
        );
        assert_eq!(
            redact_always("mail to someone@example.org now"),
            "mail to [REDACTED] now"
        );
        assert_eq!(
            redact_always("call +1 (555) 010-9999 today"),
            "call [REDACTED] today"
        );
        // Korean particles attach directly to the number.
        assert_eq!(
            redact_always("010-1234-5678로 연락 주세요 (또는 02-123-4567)"),
            "[REDACTED]로 연락 주세요 (또는 [REDACTED])"
        );
        // Neighbours separated by a single character are both caught.
        assert_eq!(
            redact_always("010-1111-2222 010-3333-4444,010-5555-6666"),
            "[REDACTED] [REDACTED],[REDACTED]"
        );
        assert_eq!(
            redact_always("a@example.com, b@example.org"),
            "[REDACTED], [REDACTED]"
        );
        assert_eq!(
            redact_always("cargo test --token abcdef -q"),
            "cargo test --token [REDACTED] -q"
        );
        assert_eq!(
            redact_always("password: hunter2\nnext"),
            "password: [REDACTED]\nnext"
        );
        assert_eq!(
            redact_always("export GITHUB_TOKEN='synthetic value'"),
            "export GITHUB_TOKEN=[REDACTED]"
        );
    }

    #[test]
    fn masks_long_high_entropy_strings_only() {
        // Split so secret scanners do not mistake the fixture for a real key.
        let random = concat!("q9XvB2mLr7TzK4wPc8YhN3dF", "s6JgA1uEo5RiC0Zb");
        assert_eq!(
            redact_always(&format!("value {random} end")),
            "value [REDACTED] end"
        );
        for ordinary in [
            // git sha, sha256, uuid
            "3f2a9c1b7d4e5f60718293a4b5c6d7e8f9012345",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "123e4567-e89b-12d3-a456-426614174000",
            "board_groups_sessions_with_children_and_expiry",
            "getUserByIdFromCacheOrDatabaseAsync2",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        ] {
            assert_eq!(redact_always(ordinary), ordinary);
        }
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for text in [
            "cargo test --workspace",
            "version 1.2.3 released",
            "src/main.rs",
            "ls -la /tmp",
            // The words alone are not secrets.
            "token count: 1234 of 200000",
            "tokens used\n1,234",
            "the password field is required",
            "Enter your password to continue",
            "reset the token and rotate the secret weekly",
            "max_tokens=4096",
            "next_token=5",
            "the --password option is deprecated",
            "password: required",
            "password: please enter it again",
            "struct Login { password: String, token: &str }",
            "token = tokens[0]",
            "let secret = load_secret(path);",
            "api_key = os.environ[\"KEY\"]",
            "apiKey: process.env.API_KEY,",
            "password=$DB_PASSWORD",
            "api_key=<your-api-key>",
            "token=\"\"",
            "PWD=/home/synthetic/project",
            "if password == \"\" { return }",
            // Words after an auth scheme name.
            "Basic usage example",
            "Bearer tokens are sent in a header",
            "Basic authentication is disabled",
            // Numbers that are not phone numbers.
            "2033-05-18 03:30:00",
            "2033-05-18T03:30:00Z",
            "192.168.0.100:8080",
            "exit code 1234567890",
            "@@ -120,7 +120,9 @@",
            "+1733400000,\n+    let started = 1733400000;",
            "const token = await fetchToken();",
            "let secret = new Secret(bytes);",
            "1,234,567 bytes in 12.5s",
            "pid 4242 port 4747",
            // Addresses that are not mailboxes.
            "git@github.com:synthetic/repo.git",
            "react@18.3.1 and @types/node@20.1.0",
            "sk_buff and sk-learn",
        ] {
            assert_eq!(redact_always(text), text);
        }
    }

    #[test]
    fn user_can_turn_secret_masking_off_but_control_sequences_still_go() {
        // The switch is process-wide, so exercise the two code paths directly.
        assert_eq!(
            plain_with("\x1b[31mpassword=hunter2\x1b[0m", false),
            "password=hunter2"
        );
        assert_eq!(
            redact_with("\x1b[31mpassword=hunter2\x1b[0m", false),
            "password=[REDACTED]"
        );
        assert!(is_enabled());
    }

    // Ported from test_data.py::test_mask_before_truncation_and_control_sequences
    #[test]
    fn masks_before_truncation_and_strips_control_sequences() {
        let long = format!("{} password=hunter2", "x".repeat(65));
        assert!(!summary(&long, 80).contains("hunter"));
        assert_eq!(redact("\x1b[31m빨강\x1b[0m\x1b]0;hidden\x07"), "빨강");
        assert_eq!(redact("\x1b[31mred\x1b(B\x1b[m (B)"), "red (B)");
        let cut = summary(&"가".repeat(100), 80);
        assert_eq!(cut.chars().count(), 80);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn masks_pem_blocks_even_when_unterminated() {
        let pem = "before\n-----BEGIN RSA PRIVATE KEY-----\nSYNTHETICBODY\n-----END RSA PRIVATE KEY-----\nafter";
        assert_eq!(redact_always(pem), "before\n[REDACTED]\nafter");
        let open = "-----BEGIN CERTIFICATE-----\nSYNTHETICBODY\nmore";
        assert_eq!(redact_always(open), "[REDACTED]");
    }

    // Ported from test_plain_privacy.py::test_redaction_line_mapping_retains_only_blank_continuations
    #[test]
    fn preserve_lines_keeps_line_count_and_is_idempotent() {
        let secret = "SYNTHETIC_CONTINUATION_SECRET";
        let blocks = [
            format!("password=\"first-line\n{secret}\""),
            format!("api_key='first-line\n{secret}'"),
            format!("-----BEGIN PRIVATE KEY-----\n{secret}\n-----END PRIVATE KEY-----"),
            format!("-----BEGIN CERTIFICATE-----\n{secret}\n-----END CERTIFICATE-----"),
            format!("password=\"first-line\ncodex\n{secret}\nexec\nlast-line\""),
            format!(
                "-----BEGIN RSA PRIVATE KEY-----\ncodex\n{secret}\n-----END RSA PRIVATE KEY-----"
            ),
        ];
        for block in blocks {
            let text = format!("{block}\nVISIBLE_AFTER");
            let safe = redact_preserving_lines(&text);
            assert!(!safe.contains(secret));
            assert_eq!(safe.matches('\n').count(), text.matches('\n').count());
            assert_eq!(safe.split('\n').next_back(), Some("VISIBLE_AFTER"));
            assert_eq!(redact_preserving_lines(&safe), safe);
        }
    }
}
