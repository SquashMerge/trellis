//! #1376 part 2: the proposed-change patch is parsed within its bounds and applied exactly.
use super::*;

fn parse(text: &str) -> Result<Patch> {
    parse_patch(text, CLI_PATCH_BYTES)
}

fn message(error: anyhow::Error) -> String {
    error.to_string()
}

const EDIT: &str = "diff --git a/src/low.rs b/src/low.rs\nindex 1111111..2222222 100644\n--- a/src/low.rs\n+++ b/src/low.rs\n@@ -1,2 +1,3 @@\n pub fn run() {\n+    crate::high::target();\n }\n";

#[test]
fn an_edit_applies_at_its_stated_line_with_exact_context() {
    let patch = parse(EDIT).unwrap();
    assert_eq!(patch.files.len(), 1);
    let changes = patch.changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].path, "src/low.rs");
    assert_eq!(changes[0].change, FileChange::Modified);
    let applied = changes[0].patch.apply(Some("pub fn run() {\n}\n")).unwrap();
    assert_eq!(applied, "pub fn run() {\n    crate::high::target();\n}\n");
    // The digest keys the proposal: the same text, the same digest.
    assert_eq!(patch.digest, parse(EDIT).unwrap().digest);
    assert_eq!(patch.digest.len(), 64);
}

#[test]
fn a_hunk_that_does_not_match_is_a_patch_conflict_naming_section_and_hunk() {
    let patch = parse(EDIT).unwrap();
    for base in [
        // Different context.
        "pub fn walk() {\n}\n",
        // Shifted: no offset search.
        "\npub fn run() {\n}\n",
        // Too short.
        "pub fn run() {\n",
    ] {
        let error = message(patch.files[0].apply(Some(base)).unwrap_err());
        assert_eq!(
            error, "patch_conflict: file section 1, hunk 1 does not apply at the pinned revision",
            "{base:?}"
        );
    }
    assert!(
        message(patch.files[0].apply(None).unwrap_err())
            .starts_with("patch_conflict: file section 1 changes a path")
    );
}

#[test]
fn added_deleted_and_renamed_files() {
    let text = "diff --git a/src/new.rs b/src/new.rs\nnew file mode 100644\nindex 0000000..1111111\n--- /dev/null\n+++ b/src/new.rs\n@@ -0,0 +1,2 @@\n+pub fn new() {}\n+// end\ndiff --git a/src/gone.rs b/src/gone.rs\ndeleted file mode 100644\n--- a/src/gone.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-pub fn gone() {}\ndiff --git a/src/old.rs b/src/moved.rs\nsimilarity index 90%\nrename from src/old.rs\nrename to src/moved.rs\n--- a/src/old.rs\n+++ b/src/moved.rs\n@@ -1 +1 @@\n-pub fn a() {}\n+pub fn b() {}\n";
    let patch = parse(text).unwrap();
    let changes: Vec<_> = patch
        .changes()
        .iter()
        .map(|change| (change.path.to_owned(), change.change))
        .collect();
    assert_eq!(
        changes,
        [
            ("src/new.rs".to_owned(), FileChange::Added),
            ("src/gone.rs".to_owned(), FileChange::Deleted),
            ("src/old.rs".to_owned(), FileChange::Deleted),
            ("src/moved.rs".to_owned(), FileChange::Added),
        ]
    );
    assert_eq!(
        patch.files[0].apply(None).unwrap(),
        "pub fn new() {}\n// end\n"
    );
    assert!(
        message(patch.files[0].apply(Some("x\n")).unwrap_err())
            .starts_with("patch_conflict: file section 1 adds a path")
    );
    assert_eq!(
        patch.files[1].apply(Some("pub fn gone() {}\n")).unwrap(),
        ""
    );
    // A deletion must remove every line.
    assert!(
        message(
            patch.files[1]
                .apply(Some("pub fn gone() {}\nmore\n"))
                .unwrap_err()
        )
        .starts_with("patch_conflict: file section 2")
    );
    assert_eq!(
        patch.files[2].apply(Some("pub fn a() {}\n")).unwrap(),
        "pub fn b() {}\n"
    );
    // A pure rename and an empty added file need no hunks.
    let pure = "diff --git a/a.py b/b.py\nsimilarity index 100%\nrename from a.py\nrename to b.py\ndiff --git a/empty.py b/empty.py\nnew file mode 100644\nindex 0000000..e69de29\n";
    let patch = parse(pure).unwrap();
    assert_eq!(patch.files[0].apply(Some("x = 1\n")).unwrap(), "x = 1\n");
    assert_eq!(patch.files[1].new.as_deref(), Some("empty.py"));
    assert_eq!(patch.files[1].apply(None).unwrap(), "");
}

#[test]
fn no_newline_markers_and_quoted_paths() {
    let text = "diff --git \"a/src/sp\\303\\251cial \\\"x\\\".py\" \"b/src/sp\\303\\251cial \\\"x\\\".py\"\n--- \"a/src/sp\\303\\251cial \\\"x\\\".py\"\n+++ \"b/src/sp\\303\\251cial \\\"x\\\".py\"\n@@ -1 +1 @@\n-a = 1\n\\ No newline at end of file\n+a = 2\n";
    let patch = parse(text).unwrap();
    assert_eq!(
        patch.files[0].old.as_deref(),
        Some("src/sp\u{e9}cial \"x\".py")
    );
    assert_eq!(patch.files[0].apply(Some("a = 1")).unwrap(), "a = 2\n");
    // The marker is exact: a base that ends in a newline does not match.
    assert!(patch.files[0].apply(Some("a = 1\n")).is_err());
    // Invalid UTF-8 in a quoted path is refused.
    let bad = "diff --git \"a/\\377.py\" \"b/\\377.py\"\n--- \"a/\\377.py\"\n+++ \"b/\\377.py\"\n@@ -1 +1 @@\n-a\n+b\n";
    assert_eq!(
        message(parse(bad).unwrap_err()),
        "invalid_request: patch line 2: invalid path"
    );
}

#[test]
fn refusals_name_the_patch_line_and_never_echo_its_text() {
    let cases = [
        (
            "garbage\n",
            "invalid_request: patch line 1: expected a `diff --git` line",
        ),
        (
            "diff --git a/a.png b/a.png\nindex 1..2 100644\nBinary files a/a.png and b/a.png differ\n",
            "invalid_request: patch line 3: binary patches are not supported",
        ),
        (
            "diff --git a/a.py b/c.py\nsimilarity index 100%\ncopy from a.py\ncopy to c.py\n",
            "invalid_request: patch line 3: copies are not supported",
        ),
        (
            "diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n",
            "invalid_request: patch line 1: mode-only changes are not supported",
        ),
        (
            "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1,2 +1,2 @@\n-a\n+b\n",
            "invalid_request: patch line 6: hunk ends before its line counts",
        ),
        (
            "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-a\n+b\n+c\n",
            "invalid_request: patch line 7: expected a hunk or a `diff --git` line",
        ),
        (
            "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -x +1 @@\n",
            "invalid_request: patch line 4: invalid hunk header",
        ),
        (
            "diff --git a/../a.py b/../a.py\n--- a/../a.py\n+++ b/../a.py\n@@ -1 +1 @@\n-a\n+b\n",
            "invalid_request: patch line 2: invalid path",
        ),
        (
            "diff --git a/a.py b/a.py\n--- a.py\n+++ b/a.py\n@@ -1 +1 @@\n-a\n+b\n",
            "invalid_request: patch line 2: invalid path",
        ),
        (
            "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -3 +3 @@\n-c\n+d\n@@ -1 +1 @@\n-a\n+b\n",
            "invalid_request: patch line 7: hunks overlap or are out of order",
        ),
        (
            "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -2 +2 @@\n-a\n+b\n",
            "invalid_request: patch line 7: two sections change one path",
        ),
        (
            "diff --git a/a.py b/a.py\nwhatever\n",
            "invalid_request: patch line 2: unexpected header line",
        ),
        ("", "invalid_request: patch: empty"),
    ];
    for (text, expected) in cases {
        assert_eq!(message(parse(text).unwrap_err()), expected, "{text:?}");
    }
}

#[test]
fn bounds_on_bytes_sections_and_hunks() {
    // Bytes: the MCP tool's bound and the CLI's.
    let long = format!(
        "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-a\n+{}\n",
        "b".repeat(MCP_PATCH_BYTES)
    );
    assert_eq!(
        message(parse_patch(&long, MCP_PATCH_BYTES).unwrap_err()),
        format!("invalid_request: patch: larger than {MCP_PATCH_BYTES} bytes")
    );
    assert!(parse_patch(&long, CLI_PATCH_BYTES).is_ok());
    // Sections: 64 is accepted, 65 is not.
    let section = |i: usize| {
        format!(
            "diff --git a/f{i}.py b/f{i}.py\n--- a/f{i}.py\n+++ b/f{i}.py\n@@ -1 +1 @@\n-a\n+b\n"
        )
    };
    let sections = |n: usize| (0..n).map(section).collect::<String>();
    assert_eq!(
        parse(&sections(PATCH_FILES)).unwrap().files.len(),
        PATCH_FILES
    );
    assert_eq!(
        message(parse(&sections(PATCH_FILES + 1)).unwrap_err()),
        format!("invalid_request: patch: more than {PATCH_FILES} file sections")
    );
    // Hunks: 2,048 over all sections is accepted, one more is not.
    let hunks = |n: usize| {
        let mut text = String::from("diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n");
        for i in 0..n {
            text.push_str(&format!(
                "@@ -{line} +{line} @@\n-a\n+b\n",
                line = 2 * i + 1
            ));
        }
        text
    };
    assert!(parse(&hunks(PATCH_HUNKS)).is_ok());
    assert_eq!(
        message(parse(&hunks(PATCH_HUNKS + 1)).unwrap_err()),
        format!("invalid_request: patch: more than {PATCH_HUNKS} hunks")
    );
}

#[test]
fn a_patched_rules_file_is_parsed_and_located() {
    let live =
        crate::rules::parse("version = 1\n[layers.high]\norder = 1\npaths = [\"src/high.rs\"]\n")
            .unwrap();
    let patch = |body: &str| {
        parse(&format!(
            "diff --git a/.trellis/rules.toml b/.trellis/rules.toml\n--- a/.trellis/rules.toml\n+++ b/.trellis/rules.toml\n{body}"
        ))
        .unwrap()
    };
    let proposed = proposed_rules(
        &patch("@@ -4 +4 @@\n-paths = [\"src/high.rs\"]\n+paths = [\"src/h*.rs\"]\n"),
        &live,
    )
    .unwrap()
    .expect("a proposed rules file");
    assert_ne!(proposed.content_hash, live.content_hash);
    assert!(proposed.text.contains("src/h*.rs"));
    // An invalid proposed file is the located `invalid_rules` of that file.
    let error = proposed_rules(&patch("@@ -3 +3 @@\n-order = 1\n+order = \"x\"\n"), &live)
        .err()
        .unwrap();
    assert!(crate::rules::diagnostic(&error).is_some(), "{error}");
    // A patch that leaves it alone proposes none.
    assert!(
        proposed_rules(&parse(EDIT).unwrap(), &live)
            .unwrap()
            .is_none()
    );
    // Removing it is not supported.
    let removed = parse("diff --git a/.trellis/rules.toml b/.trellis/rules.toml\ndeleted file mode 100644\n--- a/.trellis/rules.toml\n+++ /dev/null\n@@ -1,4 +0,0 @@\n-version = 1\n-[layers.high]\n-order = 1\n-paths = [\"src/high.rs\"]\n").unwrap();
    assert!(
        message(proposed_rules(&removed, &live).err().unwrap())
            .starts_with("invalid_request: proposal_unsupported")
    );
}

/// Prime review: only the exact `\ No newline at end of file` ends a line without its newline;
/// any other backslash line, after a removed or an added line, is a located refusal.
#[test]
fn only_the_exact_no_newline_marker_is_accepted() {
    let exact = "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-a\n+b\n\\ No newline at end of file\n";
    assert_eq!(
        parse(exact).unwrap().files[0].apply(Some("a\n")).unwrap(),
        "b"
    );
    for (text, line) in [
        (
            "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-a\n+b\n\\ arbitrary text\n",
            7,
        ),
        (
            "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-a\n\\ No newline at end of file!\n+b\n",
            6,
        ),
    ] {
        assert_eq!(
            message(parse(text).unwrap_err()),
            format!(
                "invalid_request: patch line {line}: invalid `\\ No newline at end of file` marker"
            ),
            "{text:?}"
        );
    }
}

/// Prime review: a refused proposed rules file keeps its typed kind and coordinates, and its
/// message never repeats the patch's text.
#[test]
fn a_refused_proposed_rules_file_never_echoes_the_patch() {
    let live =
        crate::rules::parse("version = 1\n[layers.high]\norder = 1\npaths = [\"src/high.rs\"]\n")
            .unwrap();
    let patch = |body: &str| {
        parse(&format!(
            "diff --git a/.trellis/rules.toml b/.trellis/rules.toml\n--- a/.trellis/rules.toml\n+++ b/.trellis/rules.toml\n{body}"
        ))
        .unwrap()
    };
    for (body, line) in [
        // An unknown key.
        ("@@ -3 +3,2 @@\n order = 1\n+SENTINEL_KEY = 1\n", 4),
        // An invalid value a validator would interpolate.
        (
            "@@ -4 +4 @@\n-paths = [\"src/high.rs\"]\n+paths = [\"SENTINEL_VALUE[\"]\n",
            4,
        ),
    ] {
        let error = proposed_rules(&patch(body), &live).err().unwrap();
        let diagnostic = crate::rules::diagnostic(&error).expect("a located diagnostic");
        let text = diagnostic.to_string();
        assert!(!text.contains("SENTINEL"), "{text}");
        assert!(!error.to_string().contains("SENTINEL"), "{error}");
        assert_eq!(diagnostic["line"], line, "{diagnostic}");
        assert_eq!(diagnostic["code"], "invalid_rules");
        assert!(
            diagnostic["kind"]
                .as_str()
                .is_some_and(|kind| !kind.is_empty())
        );
    }
}

/// Prime review: the CLI sends its patch as base64, decoded under the CLI's bound.
#[test]
fn a_cli_patch_arrives_as_base64_within_the_bound() {
    use base64::Engine;
    let encode = |text: &[u8]| base64::engine::general_purpose::STANDARD.encode(text);
    let arguments = serde_json::json!({"patchBase64": encode(EDIT.as_bytes())});
    let decoded = patch_argument(&arguments).unwrap();
    assert_eq!(decoded, EDIT);
    assert_eq!(
        patch_argument(&serde_json::json!({"patch": EDIT})).unwrap(),
        EDIT
    );
    let at_bound = vec![b'a'; CLI_PATCH_BYTES];
    assert_eq!(
        patch_argument(&serde_json::json!({"patchBase64": encode(&at_bound)}))
            .unwrap()
            .len(),
        CLI_PATCH_BYTES
    );
    for (value, expected) in [
        (
            encode(&vec![b'a'; CLI_PATCH_BYTES + 1]),
            format!("invalid_request: patch: larger than {CLI_PATCH_BYTES} bytes"),
        ),
        (
            "not base64!".to_owned(),
            "invalid_request: patch: invalid base64".to_owned(),
        ),
        (
            encode(&[0xff, 0xfe]),
            "invalid_request: patch: not UTF-8".to_owned(),
        ),
    ] {
        let error = patch_argument(&serde_json::json!({"patchBase64": value}))
            .err()
            .unwrap();
        assert_eq!(error.to_string(), expected);
    }
}
