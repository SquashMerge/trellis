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
    /// A Groovy script holds a `/` in code: one that is neither part of a `//` or `/* */`
    /// comment nor inside an ordinary string. It could open a slashy (`/.../`) or dollar-slashy
    /// (`$/.../$`) string, which the pass does not parse, so the views are uncertain and a reader
    /// infers no literal at all. Division is rare in build scripts, and each reader's fallback is
    /// safe.
    pub uncertain: bool,
}

/// The views of `text`, a `build.gradle` (`kotlin` false) or a `build.gradle.kts` script.
/// Comments are `//` to the end of the line and `/* ... */`, nested in Kotlin. Strings are
/// `"""..."""`, Groovy's triple-single-quoted strings, and `"..."` or `'...'` with backslash
/// escapes, which end at the line's end. In a Groovy script, any other `/` in code makes it
/// [`Masked::uncertain`] (supervisor ruling, 2026-12-04): Groovy's slashy and dollar-slashy
/// strings are not parsed. A `$/` in code is checked before comments, since `$//` and `$/*` open
/// a dollar-slashy string. The pass is one linear scan, so it is bounded by the script's size.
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
    let mut uncertain = false;
    let mut at = 0;
    while at < bytes.len() {
        // A Groovy dollar-slashy opener comes before any comment: `$//` and `$/*` open a string,
        // not a comment.
        if !kotlin && starts(at, b"$/") {
            uncertain = true;
            break;
        }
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
            let quote = &bytes[at..at + 3];
            let end = bytes[at + 3..]
                .windows(3)
                .position(|window| window == quote)
                .map_or(bytes.len(), |n| at + 3 + n + 3);
            blank(&mut with_strings, at, end);
            blank(&mut code, at, end);
            at = end;
        } else if !kotlin && bytes[at] == b'/' {
            // Possibly a slashy or dollar-slashy string, which the pass does not parse.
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
