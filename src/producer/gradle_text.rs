//! A bounded lexical pass over a Gradle build script (Groovy or Kotlin DSL), shared by the
//! readers that take a literal from one (#1510): the JDK toolchain and the configured `buildDir`.
//! It separates code from comments and strings, and evaluates nothing. Each view has the same
//! bytes, and the same line breaks, at the same offsets as the script.

/// Two views of a build script.
pub struct Masked {
    /// Comments and multi-line strings blanked; single-line string literals kept, so a reader
    /// can take a literal argument.
    pub code_and_strings: String,
    /// Comments and every string blanked: what is code. A reader finds a call or an assignment
    /// here, so text inside a comment or a string never counts.
    pub code: String,
    /// A Groovy `/` that could open a slashy string (`/.../`), which the pass cannot tell from
    /// division. The views are uncertain from there, so a reader infers no literal at all.
    pub uncertain: bool,
}

/// The views of `text`, a `build.gradle` (`kotlin` false) or a `build.gradle.kts` script.
/// Comments are `//` to the end of the line and `/* ... */`, nested in Kotlin. Strings are
/// `"""..."""`, Groovy's `'''...'''` and dollar-slashy `$/.../$`, and `"..."` or `'...'` with
/// backslash escapes, which end at the line's end. A Groovy `/` where an expression may start (at
/// the start of a line, or after an operator, a separator or an opening bracket) could open a
/// slashy string, so the views are [`Masked::uncertain`] from there. The pass is one linear scan,
/// so it is bounded by the script's size.
pub fn mask(text: &str, kotlin: bool) -> Masked {
    let bytes = text.as_bytes();
    let mut with_strings = bytes.to_vec();
    let mut code = bytes.to_vec();
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for byte in &mut out[from..to] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    let starts = |at: usize, token: &[u8]| bytes[at..].starts_with(token);
    // The end of the span from `at` closed by `close` after `open_len` bytes, or the script's
    // end when nothing closes it.
    let closed = |at: usize, open_len: usize, close: &[u8]| {
        bytes[at + open_len..]
            .windows(close.len())
            .position(|window| window == close)
            .map_or(bytes.len(), |n| at + open_len + n + close.len())
    };
    let mut uncertain = false;
    let mut at = 0;
    while at < bytes.len() {
        if starts(at, b"//") {
            let end = bytes[at..]
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |n| at + n);
            blank(&mut with_strings, at, end);
            blank(&mut code, at, end);
            at = end;
        } else if starts(at, b"/*") {
            let mut depth = 1;
            let mut end = at + 2;
            while end < bytes.len() && depth > 0 {
                if starts(end, b"*/") {
                    depth -= 1;
                    end += 2;
                } else if kotlin && starts(end, b"/*") {
                    depth += 1;
                    end += 2;
                } else {
                    end += 1;
                }
            }
            blank(&mut with_strings, at, end);
            blank(&mut code, at, end);
            at = end;
        } else if starts(at, b"\"\"\"") || (!kotlin && starts(at, b"'''")) {
            let end = closed(at, 3, &bytes[at..at + 3]);
            blank(&mut with_strings, at, end);
            blank(&mut code, at, end);
            at = end;
        } else if !kotlin && starts(at, b"$/") {
            // Groovy's dollar-slashy string: `$/` opens it unambiguously, `/$` closes it.
            let end = closed(at, 2, b"/$");
            blank(&mut with_strings, at, end);
            blank(&mut code, at, end);
            at = end;
        } else if !kotlin && bytes[at] == b'/' && may_start_expression(&bytes[..at]) {
            // Possibly a slashy string, which only a parser could tell from division.
            uncertain = true;
            break;
        } else if bytes[at] == b'"' || bytes[at] == b'\'' {
            let quote = bytes[at];
            let mut end = at + 1;
            while end < bytes.len() && bytes[end] != quote && bytes[end] != b'\n' {
                end += if bytes[end] == b'\\' { 2 } else { 1 };
            }
            let end = (end + 1).min(bytes.len());
            blank(&mut code, at, end);
            at = end;
        } else {
            at += 1;
        }
    }
    // Only ASCII bytes were written, each over a whole span that began at an ASCII byte, so a
    // multi-byte character is either kept whole or fully blanked.
    let view = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    Masked {
        code_and_strings: view(with_strings),
        code: view(code),
        uncertain,
    }
}

/// Whether an expression may start after `before`: at the start of the script or of a line, or
/// after an operator, a separator or an opening bracket. After a name, a literal or a closing
/// bracket, a `/` is division.
fn may_start_expression(before: &[u8]) -> bool {
    match before
        .iter()
        .rev()
        .find(|byte| !matches!(byte, b' ' | b'\t' | b'\r'))
    {
        None | Some(b'\n') => true,
        Some(byte) => b"=([{,;:!&|?~+-*%<>^".contains(byte),
    }
}
