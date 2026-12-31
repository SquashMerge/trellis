//! Real scip-typescript (JavaScript mode) and Pyrefly through the restricted profile, and Pyrefly
//! through the trusted one.
//! Each producer has a default variant that skips with `SKIP producer_unavailable: <reason>`
//! when it is not provisioned (CI), and a strict `#[ignore]` variant that fails instead and
//! prints an `E2E-EVIDENCE` line on pass. Nothing is installed.
#![cfg(feature = "test-support")]

use crate::real;
use crate::support;
use real::{Availability, Case};

const TYPESCRIPT: Case = Case {
    producer: "scip-typescript",
    fixture: "javascript",
    extension: "js",
    trust: "restricted",
};
const PYTHON: Case = Case {
    producer: "pyrefly",
    fixture: "python",
    extension: "py",
    trust: "restricted",
};

#[test]
fn scip_typescript_javascript_restricted_end_to_end() {
    real::run_case(&TYPESCRIPT, Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn scip_typescript_javascript_restricted_end_to_end_strict() {
    assert!(real::run_case(&TYPESCRIPT, Availability::Required).is_some());
}

/// The checkout's root `tsconfig.json` in a mixed run.
#[derive(Clone, Copy, Debug)]
enum RootTsconfig {
    /// The fixture's own.
    Own,
    /// Deleted, so the plan generates its own.
    Generated,
    /// `extends` an npm package (#799), present in the checkout's `node_modules` or not.
    PackageExtends { installed: bool },
}

/// The package's options and the root's own, split as an npm-shared config splits them.
const PACKAGE_BASE: &str =
    r#"{"compilerOptions":{"allowJs":true,"jsx":"preserve","target":"es2022"}}"#;
const EXTENDING_ROOT: &str = r#"{
  "extends": "@fixture/tsconfig",
  "compilerOptions": {"baseUrl": "src", "paths": {"@app/*": ["app/*"]}, "rootDirs": ["src", "generated"]},
}"#;

/// The mixed TypeScript and JavaScript fixture through one real scip-typescript run
/// (Decision 0020): the artifact covers both languages.
fn typescript_mixed(tsconfig: RootTsconfig, availability: Availability) -> Option<String> {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/typescript-mixed");
    let checkout = support::start_checkout(
        |root| {
            real::copy_tree(&fixture, root);
            match tsconfig {
                RootTsconfig::Own => {}
                RootTsconfig::Generated => {
                    std::fs::remove_file(root.join("tsconfig.json")).unwrap();
                }
                RootTsconfig::PackageExtends { installed } => {
                    std::fs::write(root.join("tsconfig.json"), EXTENDING_ROOT).unwrap();
                    if installed {
                        let package = root.join("node_modules/@fixture/tsconfig");
                        std::fs::create_dir_all(&package).unwrap();
                        std::fs::write(package.join("tsconfig.json"), PACKAGE_BASE).unwrap();
                    }
                }
            }
        },
        &[],
    );
    let plan = availability.resolve(
        "scip-typescript",
        real::plan(&checkout, "scip-typescript", "restricted", &[]),
    )?;
    assert_eq!(
        plan["producer"]["languages"],
        serde_json::json!(["javascript", "typescript"])
    );
    let generated = plan["inputs"]["generatedConfig"].as_array().unwrap();
    let expected = match tsconfig {
        RootTsconfig::Own => 0,
        // The generated default, which also replaces a root whose package is absent.
        RootTsconfig::Generated | RootTsconfig::PackageExtends { installed: false } => 1,
        // The rewritten root and the package's config.
        RootTsconfig::PackageExtends { installed: true } => 2,
    };
    assert_eq!(generated.len(), expected, "{generated:?}");
    let replaced = matches!(tsconfig, RootTsconfig::PackageExtends { .. });
    assert_eq!(
        plan["inputs"]["omitted"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["path"] == "tsconfig.json"),
        replaced,
        "{}",
        plan["inputs"]["omitted"]
    );
    let documents: usize = ["js", "mjs", "cjs", "jsx", "ts", "tsx", "mts", "cts"]
        .iter()
        .map(|extension| real_documents(&fixture, extension))
        .sum();
    assert_eq!(plan["inputs"]["documents"]["requested"], documents);
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let before = support::workspace_tree_digest(&checkout.root);
    let output = real::producer_command(
        &checkout,
        "run",
        "scip-typescript",
        &["--trust", "restricted", "--plan-sha256", &hash],
    )
    .output()
    .unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "no JSON on stdout; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(reply["outcome"], "imported", "{reply}");
    let report = &reply["import"]["report"];
    let artifacts = report["artifacts"].as_array().unwrap();
    assert_eq!(artifacts.len(), 1, "{report}");
    assert_eq!(
        artifacts[0]["languages"],
        serde_json::json!(["javascript", "typescript"])
    );
    assert!(artifacts[0]["claims"].as_u64().unwrap() > 0, "{report}");
    for language in ["javascript", "typescript"] {
        let row = report["languages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["language"] == language)
            .unwrap_or_else(|| panic!("no {language} report: {report}"));
        assert_eq!(row["failed"], 0, "{language}: {row}");
        assert!(row["complete"].as_u64().unwrap() > 0, "{language}: {row}");
    }
    assert_eq!(
        support::workspace_tree_digest(&checkout.root),
        before,
        "the run changed the workspace"
    );
    let line = format!(
        "E2E-EVIDENCE producer=scip-typescript language=typescript rootTsconfig={tsconfig:?} documents={documents} claims={}",
        artifacts[0]["claims"]
    );
    println!("{line}");
    Some(line)
}

fn real_documents(fixture: &std::path::Path, extension: &str) -> usize {
    fn walk(dir: &std::path::Path, extension: &str, count: &mut usize) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, extension, count);
            } else if path.extension().is_some_and(|e| e == extension) {
                *count += 1;
            }
        }
    }
    let mut count = 0;
    walk(fixture, extension, &mut count);
    count
}

#[test]
fn scip_typescript_typescript_restricted_end_to_end() {
    typescript_mixed(RootTsconfig::Own, Availability::SkipIfUnavailable);
    typescript_mixed(RootTsconfig::Generated, Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn scip_typescript_typescript_restricted_end_to_end_strict() {
    assert!(typescript_mixed(RootTsconfig::Own, Availability::Required).is_some());
    assert!(typescript_mixed(RootTsconfig::Generated, Availability::Required).is_some());
}

/// The Angular-shaped fixture's sources, as the run's documents name them.
const ANGULAR_SOURCES: [&str; 6] = [
    "src/app/app.component.spec.ts",
    "src/app/app.component.ts",
    "src/app/hero.service.ts",
    "src/app/lazy/lazy.module.ts",
    "src/main.ts",
    "src/typings.d.ts",
];

/// #1511: an Angular-shaped checkout. The solution-style root references `tsconfig.app.json`,
/// which lists only `src/main.ts`, and `tsconfig.spec.json`; both projects include
/// `src/typings.d.ts`. One real scip-typescript run follows the references, indexes every app
/// and spec file once, and the run covers the checkout without a warning. With `entry_only`,
/// the root is instead a config that includes only `src/main.ts` (not `files`, so it is not
/// widened): the run covers one of the six sources and warns, in the reply and in
/// `producer status`.
fn typescript_angular(entry_only: bool, availability: Availability) -> Option<String> {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/typescript-angular");
    let checkout = support::start_checkout(
        |root| {
            real::copy_tree(&fixture, root);
            if entry_only {
                std::fs::write(
                    root.join("tsconfig.json"),
                    r#"{"include": ["src/main.ts"]}"#,
                )
                .unwrap();
            }
        },
        &[],
    );
    let plan = availability.resolve(
        "scip-typescript",
        real::plan(&checkout, "scip-typescript", "restricted", &[]),
    )?;
    let references = plan["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|setting| setting["name"] == "typescript.projectReferences")
        .unwrap();
    let generated: Vec<&str> = plan["inputs"]["generatedConfig"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    if entry_only {
        assert_eq!(references["value"], serde_json::json!([]), "{references}");
        assert!(generated.is_empty(), "{generated:?}");
    } else {
        assert_eq!(
            references["value"],
            serde_json::json!(["tsconfig.app.json", "tsconfig.spec.json"]),
            "{references}"
        );
        // The entry-only app project is widened; the spec project is not.
        assert_eq!(generated, ["worktree/tsconfig.app.json"]);
    }
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let output = real::producer_command(
        &checkout,
        "run",
        "scip-typescript",
        &["--trust", "restricted", "--plan-sha256", &hash],
    )
    .output()
    .unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "no JSON on stdout; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(reply["outcome"], "imported", "{reply}");
    let report = &reply["import"]["report"];
    let typescript = report["languages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["language"] == "typescript")
        .unwrap_or_else(|| panic!("no typescript report: {report}"));
    let coverage = &reply["coverage"];
    assert_eq!(coverage["sources"], ANGULAR_SOURCES.len(), "{coverage}");
    if entry_only {
        assert_eq!(coverage["documents"], 1, "{coverage}");
        let warning = coverage["warning"].as_str().unwrap();
        assert!(warning.contains("cover 1 of the checkout's 6"), "{warning}");
        assert!(
            warning.contains("tsconfig.json, with no project references"),
            "{warning}"
        );
        let mut command = checkout.cli();
        for (name, value) in real::real_producer_env() {
            command.env(name, value);
        }
        let status: serde_json::Value = serde_json::from_slice(
            &command
                .args(["producer", "status", "--workspace"])
                .arg(&checkout.root)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        let entry = status["producers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "scip-typescript")
            .unwrap();
        assert_eq!(entry["coverage"]["warning"], warning, "{entry}");
    } else {
        // Every app and spec file has a document, including the ones only imports reach and
        // the declaration file both projects include.
        assert_eq!(typescript["failed"], 0, "{typescript}");
        assert_eq!(coverage["documents"], ANGULAR_SOURCES.len(), "{coverage}");
        assert_eq!(coverage["warning"], serde_json::Value::Null, "{coverage}");
    }
    let line = format!(
        "E2E-EVIDENCE producer=scip-typescript fixture=typescript-angular entryOnly={entry_only} documents={} claims={}",
        coverage["documents"], report["artifacts"][0]["claims"]
    );
    println!("{line}");
    Some(line)
}

#[test]
fn scip_typescript_angular_references_restricted_end_to_end() {
    typescript_angular(false, Availability::SkipIfUnavailable);
    typescript_angular(true, Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn scip_typescript_angular_references_restricted_end_to_end_strict() {
    assert!(typescript_angular(false, Availability::Required).is_some());
    assert!(typescript_angular(true, Availability::Required).is_some());
}

/// The `callers` section of `target`.
fn callers_section(mcp: &mut crate::producer_auto::Mcp, target: &str) -> serde_json::Value {
    let answer = crate::producer_auto::explored(mcp, &target.into(), "callers");
    let section = answer["data"]["sections"][0].clone();
    assert!(section.is_object(), "{target}: {answer}");
    section
}

/// The list of calls isn't `complete`, because of a call without a proved target.
fn assert_unproven_list(section: &serde_json::Value) {
    let completeness = &section["meta"]["native"]["incoming"]["completeness"];
    assert!(
        ["listed", "gaps"].contains(&completeness["status"].as_str().unwrap()),
        "{section}"
    );
    let reasons = completeness["reasons"].as_array().unwrap();
    assert!(reasons.contains(&"unprovenSites".into()), "{section}");
}

/// How many files the uses of a list of callers leave out because no evidence covers them.
fn files_not_checked(section: &serde_json::Value) -> u64 {
    let uses = &section["meta"]["native"]["incoming"]["uses"];
    assert!(uses.is_object(), "{section}");
    uses["filesNotChecked"].as_u64().unwrap_or(0)
}

/// Runs scip-typescript over the checkout, and returns the reply of the import.
fn typescript_import(
    checkout: &support::Checkout,
    availability: Availability,
) -> Option<serde_json::Value> {
    let plan = availability.resolve(
        "scip-typescript",
        real::plan(checkout, "scip-typescript", "restricted", &[]),
    )?;
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let output = real::producer_command(
        checkout,
        "run",
        "scip-typescript",
        &["--trust", "restricted", "--plan-sha256", &hash],
    )
    .output()
    .unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "no JSON on stdout; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(reply["outcome"], "imported", "{reply}");
    Some(reply)
}

fn write_sources(root: &std::path::Path, files: &[(&str, &str)]) {
    std::fs::create_dir(root.join(".git")).unwrap();
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

/// #1979: scip-typescript numbers `Box` of `k1` and of `k2` apart in each of two projects, so the
/// use of `k2`'s class in `shapes` carries the number that `k1`'s has in `text`. Neither class's
/// callers say where that call goes, and neither list is `complete`. An ordinary name stays bound.
fn typescript_numbered_names(availability: Availability) -> Option<()> {
    let checkout = support::start_checkout(
        |root| {
            write_sources(
                root,
                &[
                    (
                        "packages/text/src/index.ts",
                        "export const k1 = { Box: class Box { open() { return 1; } static make() { return 1; } } };\n\
                         export const k2 = { Box: class Box { open() { return 2; } static make() { return 2; } } };\n\
                         export function shout() { return new k1.Box().open(); }\n",
                    ),
                    (
                        "packages/shapes/src/index.ts",
                        "import { k2, shout } from \"../../text/src/index\";\n\
                         export function area() { return new k2.Box().open() + shout(); }\n\
                         export const maker = k2.Box.make;\n\
                         export function late() { return new k2.Box()[\"open\"](); }\n",
                    ),
                    // The names of scip-typescript start with the package, so both projects agree
                    // on it.
                    (
                        "packages/text/package.json",
                        r#"{"name": "@acme/text", "version": "1.0.0"}"#,
                    ),
                    (
                        "packages/shapes/package.json",
                        r#"{"name": "@acme/shapes", "version": "1.0.0"}"#,
                    ),
                    ("packages/text/tsconfig.json", r#"{"include": ["src"]}"#),
                    ("packages/shapes/tsconfig.json", r#"{"include": ["src"]}"#),
                    (
                        "tsconfig.json",
                        r#"{"files": [], "references": [{"path": "packages/text"}, {"path": "packages/shapes"}]}"#,
                    ),
                ],
            );
        },
        &[],
    );
    let reply = typescript_import(&checkout, availability)?;
    // In `text`, the names of the two class expressions, which scip-typescript calls uses, and
    // `Box` and `open` in `shout`. In `shapes`, `Box` three times, `open` twice and `make`.
    assert_eq!(reply["coverage"]["uncertainUses"], 10, "{reply}");

    let mut mcp = crate::producer_auto::Mcp::handshake(crate::producer_auto::Mcp::start_in(
        &checkout,
        &[],
        checkout.temp.path().join("mcp.stderr"),
    ));
    let mut callers =
        |name: &str| callers_section(&mut mcp, &format!("packages/text/src/index.ts::{name}"));
    // The rows of the call or use in `shapes`, by type.
    let foreign = |section: &serde_json::Value, kind: &str| -> Vec<serde_json::Value> {
        section["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["type"] == kind && row.to_string().contains("packages/shapes"))
            .map(|row| row["row"].clone())
            .collect()
    };
    let shout = callers("shout");
    assert_eq!(
        shout["meta"]["native"]["incoming"]["completeness"]["boundSites"], 1,
        "{shout}"
    );
    for name in ["k1::Box::open", "k2::Box::open"] {
        let section = callers(name);
        let calls = foreign(&section, "incoming_call");
        assert_eq!(calls.len(), 1, "{name}: {section}");
        assert_eq!(calls[0]["bindingMatch"], "noTarget", "{name}: {section}");
        assert_unproven_list(&section);
    }
    for name in ["k1::Box::make", "k2::Box::make"] {
        let section = callers(name);
        assert!(foreign(&section, "use").is_empty(), "{name}: {section}");
        // Trellis measures no reference in `["open"]`, so it is a gap of `shapes`.
        assert_eq!(files_not_checked(&section), 1, "{name}: {section}");
    }
    // From the calling side, neither `new k2.Box()` nor `["open"]()` has a target.
    let late = "packages/shapes/src/index.ts::late".into();
    let answer = crate::producer_auto::explored(&mut mcp, &late, "callees");
    let section = &answer["data"]["sections"][0];
    let calls = &section["meta"]["native"]["outgoing"]["completeness"];
    assert_eq!(calls["boundSites"], 0, "{section}");
    assert_eq!(calls["unprovenSites"], 2, "{section}");
    assert_ne!(calls["status"], "complete", "{section}");
    Some(())
}

#[test]
fn scip_typescript_numbered_names_of_several_projects_are_unproven() {
    typescript_numbered_names(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn scip_typescript_numbered_names_of_several_projects_are_unproven_strict() {
    assert!(typescript_numbered_names(Availability::Required).is_some());
}

/// #1979: within one project a made-up name can mean the wrong code too, and the evidence doesn't
/// show it. A file that takes part in an import circle is numbered twice, a property whose type
/// comes from its context has no definition record, and scip-typescript leaves the rest of a file
/// out when an expression is too deep for it. So such a name never proves a target. An ordinary
/// function called next to it, and the variable of a shorthand, keep theirs.
fn typescript_made_up_names(availability: Availability) -> Option<()> {
    let deep = vec!["1"; 12_000].join(" + ");
    let stopped = format!(
        "import {{ stopped }} from \"./stopped-use\";\n\
         export const other = {{ Box: class Box {{ open() {{ return 2; }} }} }};\n\
         export const deep = {deep};\n\
         export const made = {{ Box: class Box {{ open() {{ return 1; }} }} }};\n\
         export const again = stopped;\n"
    );
    let files = [
        ("src/a.ts", "import \"./circle\";\nimport \"./stopped\";\n"),
        (
            "src/circle.ts",
            "import { circle } from \"./circle-use\";\n\
             function keep<T>(value: T): T { return value; }\n\
             function right() { return 1; }\n\
             function wrong() { return 2; }\n\
             export const made = keep({ start: right });\n\
             export const other = { start: wrong };\n\
             export const again = circle;\n",
        ),
        (
            "src/circle-use.ts",
            "import { made } from \"./circle\";\n\
             import { plain } from \"./plain\";\n\
             export function circle() { return made.start() + plain(); }\n",
        ),
        (
            "src/one.ts",
            "import { plain } from \"./plain\";\n\
             function keep<T>(value: T): T { return value; }\n\
             const made = keep({ start: () => 1 });\n\
             const other = { start: () => 2 };\n\
             export function one() { return made.start() + other.start() + plain(); }\n",
        ),
        ("src/plain.ts", "export function plain() { return 1; }\n"),
        (
            "src/shorthand.ts",
            "import { plain } from \"./plain\";\n\
             const cache = 1;\n\
             export const options = { cache, plain };\n",
        ),
        ("src/stopped.ts", &stopped),
        (
            "src/stopped-use.ts",
            "import { made } from \"./stopped\";\n\
             import { plain } from \"./plain\";\n\
             export function stopped() { return new made.Box().open() + plain(); }\n",
        ),
        (
            "src/type.ts",
            "import { plain } from \"./plain\";\n\
             export type Shape = { area: { size(): number } };\n\
             export function measure(shape: Shape) { return shape.area.size() + plain(); }\n",
        ),
        ("tsconfig.json", r#"{"include": ["src"]}"#),
    ];
    let checkout = support::start_checkout(|root| write_sources(root, &files), &[]);
    typescript_import(&checkout, availability)?;
    let db = rusqlite::Connection::open_with_flags(
        crate::producer_pickup::index_db(&checkout),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    // The resolution at the last `name` in `path`, and the file of its target.
    let found = |table: &str, start: &str, path: &str, name: &str| {
        let (_, text) = files.iter().find(|(file, _)| *file == path).unwrap();
        let mut statement = db
            .prepare(&format!(
                "SELECT t.resolution,t.declared_internal_path FROM {table} t
                 JOIN semantic_payloads p USING(payload_id) WHERE p.path=?1 AND t.{start}=?2"
            ))
            .unwrap();
        let rows: Vec<(String, Option<String>)> = statement
            .query_map(
                rusqlite::params![path, text.rfind(name).unwrap() as i64],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows.len(), 1, "{path}: {name}: {rows:?}");
        rows[0].clone()
    };
    let call = |path, name| found("semantic_call_bindings", "join_start", path, name);
    let used = |path, name| found("semantic_references", "start_byte", path, name);
    let none = ("unresolved".to_owned(), None);
    let bound = |path: &str| ("resolved".to_owned(), Some(path.to_owned()));
    for (path, name) in [
        ("src/circle-use.ts", "start"),
        ("src/one.ts", "start"),
        ("src/stopped-use.ts", "open"),
        ("src/type.ts", "size"),
    ] {
        assert_eq!(call(path, name), none, "{path}: {name}");
        assert_eq!(used(path, name), none, "{path}: {name}");
        assert_eq!(call(path, "plain"), bound("src/plain.ts"), "{path}");
    }
    assert_eq!(used("src/shorthand.ts", "cache"), bound("src/shorthand.ts"));
    assert_eq!(used("src/shorthand.ts", "plain"), bound("src/plain.ts"));

    let mut mcp = crate::producer_auto::Mcp::handshake(crate::producer_auto::Mcp::start_in(
        &checkout,
        &[],
        checkout.temp.path().join("mcp.stderr"),
    ));
    for name in ["made::Box::open", "other::Box::open"] {
        let section = &callers_section(&mut mcp, &format!("src/stopped.ts::{name}"));
        let calls: Vec<_> = section["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["type"] == "incoming_call")
            .collect();
        assert_eq!(calls.len(), 1, "{name}: {section}");
        assert_eq!(
            calls[0]["row"]["bindingMatch"], "noTarget",
            "{name}: {section}"
        );
        assert_unproven_list(section);
    }
    Some(())
}

#[test]
fn scip_typescript_made_up_names_prove_no_target() {
    typescript_made_up_names(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn scip_typescript_made_up_names_prove_no_target_strict() {
    assert!(typescript_made_up_names(Availability::Required).is_some());
}

/// #1979: the project may leave out the file with the definition, as `include` does here with
/// `data.ts`. The use of the numbered method still doesn't point outside the checkout: its call
/// stays in the callers without a target, and the file with `["open"]` isn't checked.
fn typescript_numbered_name_not_included(availability: Availability) -> Option<()> {
    let checkout = support::start_checkout(
        |root| {
            write_sources(
                root,
                &[
                    (
                        "data.ts",
                        "export const box = { Box: class Box { open() { return 1; } } };\n",
                    ),
                    (
                        "use.ts",
                        "import { box } from \"./data\";\n\
                         export function dot() { return new box.Box().open(); }\n\
                         export function bracket() { return new box.Box()[\"open\"](); }\n",
                    ),
                    ("tsconfig.json", r#"{"include": ["use.ts"]}"#),
                ],
            );
        },
        &[],
    );
    let reply = typescript_import(&checkout, availability)?;
    // `Box` and `open` in both functions.
    assert_eq!(reply["coverage"]["uncertainUses"], 4, "{reply}");
    let mut mcp = crate::producer_auto::Mcp::handshake(crate::producer_auto::Mcp::start_in(
        &checkout,
        &[],
        checkout.temp.path().join("mcp.stderr"),
    ));
    let section = &callers_section(&mut mcp, "data.ts::box::Box::open");
    let calls: Vec<_> = section["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["type"] == "incoming_call")
        .collect();
    assert_eq!(calls.len(), 1, "{section}");
    assert_eq!(calls[0]["row"]["bindingMatch"], "noTarget", "{section}");
    assert_unproven_list(section);
    // `use.ts`, and `data.ts`, which the project leaves out.
    assert_eq!(files_not_checked(section), 2, "{section}");
    // Nobody knows what `["open"]` in `use.ts` means, so the file's references aren't complete.
    let answer = mcp.tool(
        "trellis_explore",
        serde_json::json!({"schemaVersion": 1, "target": "use.ts", "kind": "file",
            "aspects": ["references"], "detail": "full", "limit": 50}),
    );
    let completeness = &answer["data"]["sections"][0]["meta"]["references"]["out"]["completeness"];
    assert_eq!(completeness["status"], "partial", "{answer}");
    let gap = serde_json::json!([{"path": "use.ts", "line": 1, "cause": "other"}]);
    assert_eq!(completeness["gaps"], gap, "{answer}");
    Some(())
}

#[test]
fn scip_typescript_numbered_name_of_a_file_not_included_is_unproven() {
    typescript_numbered_name_not_included(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn scip_typescript_numbered_name_of_a_file_not_included_is_unproven_strict() {
    assert!(typescript_numbered_name_not_included(Availability::Required).is_some());
}

/// #1995: two packages without a name share the names of `src/index.ts`, and so do two with the
/// same name. The import leaves the first pair's second file out, because it has too many symbols.
/// Trellis can't measure `run` in the second pair's second file, which has a syntax error. In each
/// pair both callers' calls stay in the list without a target, not only the wrong one.
fn typescript_names_in_several_files(availability: Availability) -> Option<()> {
    let run = "export function run() { return 1; }\n";
    let constants: String = (0..10_001)
        .map(|n| format!("export const c{n} = {n};\n"))
        .collect();
    let large = format!("{run}{constants}");
    let broken = "export function run( { return 2; }\n";
    let user = "import { run } from \"./index\";\nexport function use() { return run(); }\n";
    let unnamed = "{}";
    let named = r#"{"name": "@acme/pair", "version": "1.0.0"}"#;
    let checkout = support::start_checkout(
        |root| {
            write_sources(
                root,
                &[
                    ("a/package.json", unnamed),
                    ("a/src/index.ts", run),
                    ("a/src/use.ts", user),
                    ("b/package.json", unnamed),
                    ("b/src/index.ts", &large),
                    ("b/src/use.ts", user),
                    ("c/package.json", named),
                    ("c/src/index.ts", run),
                    ("c/src/use.ts", user),
                    ("d/package.json", named),
                    ("d/src/index.ts", broken),
                    ("d/src/use.ts", user),
                    ("tsconfig.json", r#"{"include": ["*/src"]}"#),
                ],
            );
        },
        &[],
    );
    let reply = typescript_import(&checkout, availability)?;
    // `run` in the import and in the call of each `use.ts`.
    assert_eq!(reply["coverage"]["uncertainUses"], 8, "{reply}");
    let mut mcp = crate::producer_auto::Mcp::handshake(crate::producer_auto::Mcp::start_in(
        &checkout,
        &[],
        checkout.temp.path().join("mcp.stderr"),
    ));
    for (function, users) in [
        ("a/src/index.ts::run", ["a/src/use.ts", "b/src/use.ts"]),
        ("b/src/index.ts::run", ["a/src/use.ts", "b/src/use.ts"]),
        ("c/src/index.ts::run", ["c/src/use.ts", "d/src/use.ts"]),
    ] {
        let section = &callers_section(&mut mcp, function);
        for user in users {
            let calls: Vec<_> = section["rows"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["type"] == "incoming_call" && row.to_string().contains(user))
                .collect();
            assert_eq!(calls.len(), 1, "{function}, {user}: {section}");
            let call = &calls[0]["row"];
            assert_eq!(call["bindingMatch"], "noTarget", "{function}: {section}");
        }
        assert_unproven_list(section);
    }
    Some(())
}

#[test]
fn scip_typescript_names_in_several_files_prove_no_target() {
    typescript_names_in_several_files(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn scip_typescript_names_in_several_files_prove_no_target_strict() {
    assert!(typescript_names_in_several_files(Availability::Required).is_some());
}

/// #799: a root `tsconfig.json` that `extends` an npm package runs, whether the package is
/// supplied from the checkout's `node_modules` or the generated tsconfig replaces the root.
#[test]
fn scip_typescript_package_extends_restricted_end_to_end() {
    for installed in [true, false] {
        typescript_mixed(
            RootTsconfig::PackageExtends { installed },
            Availability::SkipIfUnavailable,
        );
    }
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn scip_typescript_package_extends_restricted_end_to_end_strict() {
    for installed in [true, false] {
        assert!(
            typescript_mixed(
                RootTsconfig::PackageExtends { installed },
                Availability::Required
            )
            .is_some()
        );
    }
}

#[test]
fn pyrefly_restricted_end_to_end() {
    real::run_case(&PYTHON, Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn pyrefly_restricted_end_to_end_strict() {
    assert!(real::run_case(&PYTHON, Availability::Required).is_some());
}

/// #1506: Pyrefly exits 1 when its check finds type errors, after writing the index. The run is
/// done and imports that index.
fn pyrefly_type_errors(availability: Availability) -> Option<String> {
    let checkout = support::start_checkout(
        |root| {
            real::copy_tree(&real::fixture_dir("python"), root);
            std::fs::write(
                root.join("pkg/broken.py"),
                "from pkg.a import greet\n\n\ndef answer() -> int:\n    return greet(undefined_name)\n",
            )
            .unwrap();
        },
        &[],
    );
    let plan = availability.resolve(
        "pyrefly",
        real::plan(&checkout, "pyrefly", "restricted", &[]),
    )?;
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let output = real::producer_command(
        &checkout,
        "run",
        "pyrefly",
        &["--trust", "restricted", "--plan-sha256", &hash],
    )
    .output()
    .unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{}",
            crate::child::failure(
                format_args!("pyrefly run: no JSON on stdout ({error})"),
                &output,
                Some(&checkout.daemon_stderr()),
            )
        )
    });
    assert_eq!(reply["diagnostics"]["exit"]["code"], 1, "{reply}");
    assert_eq!(reply["state"], "done", "{reply}");
    assert_eq!(reply["outcome"], "imported", "{reply}");
    let artifacts = reply["import"]["report"]["artifacts"].as_array().unwrap();
    let covered: u64 = artifacts
        .iter()
        .filter_map(|a| a["documents"].as_u64())
        .sum();
    assert_eq!(covered, 4, "{reply}");
    let line = format!(
        "E2E-EVIDENCE producer=pyrefly trustProfile=restricted exit=1 state=done documents={covered}"
    );
    println!("{line}");
    Some(line)
}

/// Plan and run Pyrefly restricted on a checkout built by `setup`, and read the index the run
/// published: the Python coverage `(path, state, diagnostic)` and the call bindings
/// `(caller path, resolution, target path)`. `None` after the typed skip.
#[allow(clippy::type_complexity)]
fn pyrefly_imported(
    availability: Availability,
    setup: impl FnOnce(&std::path::Path),
) -> Option<(
    Vec<(String, String, Option<String>)>,
    Vec<(String, String, Option<String>)>,
)> {
    let checkout = support::start_checkout(setup, &[]);
    let plan = availability.resolve(
        "pyrefly",
        real::plan(&checkout, "pyrefly", "restricted", &[]),
    )?;
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let output = real::producer_command(
        &checkout,
        "run",
        "pyrefly",
        &["--trust", "restricted", "--plan-sha256", &hash],
    )
    .output()
    .unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{}",
            crate::child::failure(
                format_args!("pyrefly run: no JSON on stdout ({error})"),
                &output,
                Some(&checkout.daemon_stderr()),
            )
        )
    });
    assert_eq!(reply["state"], "done", "{reply}");
    assert_eq!(reply["outcome"], "imported", "{reply}");
    fn find(dir: &std::path::Path) -> Option<std::path::PathBuf> {
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(found) = find(&path) {
                    return Some(found);
                }
            } else if path.file_name().is_some_and(|name| name == "index.db") {
                return Some(path);
            }
        }
        None
    }
    let db = rusqlite::Connection::open_with_flags(
        find(&checkout.home).expect("the run's index"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let rows = |sql: &str| -> Vec<(String, String, Option<String>)> {
        let mut statement = db.prepare(sql).unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let coverage = rows(
        "SELECT path,state,diagnostic FROM semantic_coverage WHERE language='python' AND \
         selected=1 ORDER BY path",
    );
    let calls = rows(
        "SELECT join_document_path,resolution,declared_internal_path FROM semantic_call_bindings \
         ORDER BY 1,3",
    );
    Some((coverage, calls))
}

/// Prime2 on #1514: a src layout's modules are named below `src` and admitted, the declaration
/// and the cross-module call binding internally: `src` as the root `pyproject.toml` declares
/// it, and Prime2's reproducer, a `pyproject.toml` with only `[project]`, where `src` is the
/// conventional root pyright also adds.
fn pyrefly_src_layout(availability: Availability, pyproject: &str) -> Option<String> {
    let (coverage, calls) = pyrefly_imported(availability, |root| {
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("pyproject.toml", pyproject);
        write("src/pkg/__init__.py", "");
        write("src/pkg/a.py", "def ping():\n    return 1\n");
        write(
            "src/pkg/b.py",
            "from pkg.a import ping\n\n\ndef run():\n    return ping()\n",
        );
        write("tools/flat.py", "from pkg.b import run\n\nrun()\n");
    })?;
    for path in [
        "src/pkg/__init__.py",
        "src/pkg/a.py",
        "src/pkg/b.py",
        "tools/flat.py",
    ] {
        assert!(
            coverage.contains(&(path.to_owned(), "complete".to_owned(), None)),
            "{path}: {coverage:?}"
        );
    }
    let bound = |caller: &str, target: &str| {
        calls.contains(&(
            caller.to_owned(),
            "resolved".to_owned(),
            Some(target.to_owned()),
        ))
    };
    assert!(bound("src/pkg/b.py", "src/pkg/a.py"), "{calls:?}");
    assert!(bound("tools/flat.py", "src/pkg/b.py"), "{calls:?}");
    let declared = pyproject.contains("package-dir");
    let line = format!(
        "E2E-EVIDENCE producer=pyrefly layout=src declared={declared} covered=4 boundCalls=src/pkg/b.py->src/pkg/a.py,tools/flat.py->src/pkg/b.py"
    );
    println!("{line}");
    Some(line)
}

/// Prime2's reproducer: only `[project]`.
const SRC_CONVENTIONAL: &str = "[project]\nname = \"layout\"\n";
const SRC_DECLARED: &str =
    "[project]\nname = \"layout\"\n[tool.setuptools]\npackage-dir = { \"\" = \"src\" }\n";

#[test]
fn pyrefly_src_layout_is_admitted() {
    pyrefly_src_layout(Availability::SkipIfUnavailable, SRC_CONVENTIONAL);
    pyrefly_src_layout(Availability::SkipIfUnavailable, SRC_DECLARED);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn pyrefly_src_layout_is_admitted_strict() {
    assert!(pyrefly_src_layout(Availability::Required, SRC_CONVENTIONAL).is_some());
    assert!(pyrefly_src_layout(Availability::Required, SRC_DECLARED).is_some());
}

/// Prime2 on #1514: Pyrefly names a dotted basename as a dotted module, so `pkg/foo.bar.py`
/// and `pkg/foo/bar.py` (and `a/b.c-d.py` and `a/b/c-d.py`) would name one module and define
/// one `pong()`. The ambiguous sources are admitted under unique identities, the caller's call
/// binds only the importable module, and its call to a builtin stays external: no source is
/// left without claims.
fn pyrefly_ambiguous_modules(availability: Availability) -> Option<String> {
    let (coverage, calls) = pyrefly_imported(availability, |root| {
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("pkg/__init__.py", "");
        write("pkg/foo/__init__.py", "");
        write("pkg/foo/bar.py", "def pong():\n    return 1\n");
        write("pkg/foo.bar.py", "def pong():\n    return 2\n");
        write("a/b/c-d.py", "def ping():\n    return 3\n");
        write("a/b.c-d.py", "def ping():\n    return 4\n");
        write(
            "caller.py",
            "from pkg.foo.bar import pong\n\nprint(pong())\n",
        );
    })?;
    let state = |path: &str| {
        coverage
            .iter()
            .find(|(covered, _, _)| covered == path)
            .map(|(_, state, diagnostic)| (state.clone(), diagnostic.clone()))
            .unwrap_or_else(|| panic!("{path}: {coverage:?}"))
    };
    for path in [
        "pkg/foo.bar.py",
        "a/b.c-d.py",
        "a/b/c-d.py",
        "pkg/foo/bar.py",
        "caller.py",
        "pkg/__init__.py",
    ] {
        assert_eq!(
            state(path),
            ("complete".to_owned(), None),
            "{path}: {coverage:?}"
        );
    }
    let from_caller: Vec<_> = calls
        .iter()
        .filter(|(caller, _, _)| caller == "caller.py")
        .collect();
    assert_eq!(
        from_caller,
        [
            &("caller.py".to_owned(), "external".to_owned(), None),
            &(
                "caller.py".to_owned(),
                "resolved".to_owned(),
                Some("pkg/foo/bar.py".to_owned())
            ),
        ],
        "{calls:?}"
    );
    // Each ambiguous `pong()`/`ping()` is its own document's: no call binds to them.
    assert!(
        !calls.iter().any(|(_, _, target)| target
            .as_deref()
            .is_some_and(|t| t.contains('-') || t.ends_with("foo.bar.py"))),
        "{calls:?}"
    );
    let line = "E2E-EVIDENCE producer=pyrefly ambiguousUnique=pkg/foo.bar.py,a/b.c-d.py,a/b/c-d.py callerBinds=pkg/foo/bar.py,builtins:external".to_owned();
    println!("{line}");
    Some(line)
}

/// Prime2 on #1514: a src layout (`src/keep.py`) whose dotted `src/foo.bar.py` Pyrefly would
/// name `foo.bar` from `src`, as it names `foo/bar.py`, and a hyphenated file named like that
/// source's path-bound identity. Every document is admitted, the caller binds only `foo/bar.py`,
/// and its builtin call stays external.
fn pyrefly_mixed_src_dotted(availability: Availability) -> Option<String> {
    let lookalike = format!(
        "{}.py",
        trellis::scip_raw::ambiguous_module_name("src/foo.bar.py").replace('/', "-")
    );
    let lookalike_path = lookalike.clone();
    let (coverage, calls) = pyrefly_imported(availability, move |root| {
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("pyproject.toml", "[project]\nname = \"mixed\"\n");
        write("src/keep.py", "KEEP = 1\n");
        write("src/foo.bar.py", "def pong():\n    return 2\n");
        write("foo/__init__.py", "");
        write("foo/bar.py", "def pong():\n    return 1\n");
        write(&lookalike, "def ping():\n    return 3\n");
        write("caller.py", "from foo.bar import pong\n\nprint(pong())\n");
    })?;
    for path in [
        "src/keep.py",
        "src/foo.bar.py",
        "foo/__init__.py",
        "foo/bar.py",
        lookalike_path.as_str(),
        "caller.py",
    ] {
        assert!(
            coverage.contains(&(path.to_owned(), "complete".to_owned(), None)),
            "{path}: {coverage:?}"
        );
    }
    let from_caller: Vec<_> = calls
        .iter()
        .filter(|(caller, _, _)| caller == "caller.py")
        .collect();
    assert_eq!(
        from_caller,
        [
            &("caller.py".to_owned(), "external".to_owned(), None),
            &(
                "caller.py".to_owned(),
                "resolved".to_owned(),
                Some("foo/bar.py".to_owned())
            ),
        ],
        "{calls:?}"
    );
    let line = "E2E-EVIDENCE producer=pyrefly mixedSrcDotted=admitted lookalike=admitted callerBinds=foo/bar.py,builtins:external".to_owned();
    println!("{line}");
    Some(line)
}

#[test]
fn pyrefly_mixed_src_and_dotted_file_are_admitted() {
    pyrefly_mixed_src_dotted(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn pyrefly_mixed_src_and_dotted_file_are_admitted_strict() {
    assert!(pyrefly_mixed_src_dotted(Availability::Required).is_some());
}

#[test]
fn pyrefly_ambiguous_modules_get_unique_identities() {
    pyrefly_ambiguous_modules(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn pyrefly_ambiguous_modules_get_unique_identities_strict() {
    assert!(pyrefly_ambiguous_modules(Availability::Required).is_some());
}

#[test]
fn pyrefly_exit_one_with_an_index_is_done() {
    pyrefly_type_errors(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn pyrefly_exit_one_with_an_index_is_done_strict() {
    assert!(pyrefly_type_errors(Availability::Required).is_some());
}

#[test]
fn unavailable_producer_is_typed_skip() {
    let checkout = support::start_checkout(
        |root| real::copy_tree(&real::fixture_dir("javascript"), root),
        &[],
    );
    let not_a_package = checkout.root.join("package.json");
    let forced = || {
        real::plan(
            &checkout,
            "scip-typescript",
            "restricted",
            &["--executable", not_a_package.to_str().unwrap()],
        )
    };
    let reason = forced().unwrap_err();
    assert!(
        reason.contains("not an npm package entry point"),
        "{reason}"
    );
    assert!(
        Availability::SkipIfUnavailable
            .resolve("scip-typescript", forced())
            .is_none()
    );
    let strict =
        std::panic::catch_unwind(|| Availability::Required.resolve("scip-typescript", forced()));
    assert!(strict.is_err(), "the strict variant must fail, not skip");
}

/// One line of 10,001 function declarations: the shape of a committed minified bundle, over
/// the 10,000-symbols-per-document cap under real scip-typescript.
fn minified_bundle() -> String {
    let mut bundle = String::new();
    for n in 0..10_001 {
        bundle.push_str(&format!("function b{n}(){{}}"));
    }
    bundle.push('\n');
    bundle
}

/// #634: a real scip-typescript artifact whose one generated bundle is over the per-document
/// symbol cap imports every other document; the bundle is reported partial with
/// `document_cap_exceeded` and no facts.
fn bundle_over_symbol_cap(availability: Availability) -> Option<()> {
    let checkout = support::start_checkout(
        |root| {
            real::copy_tree(&real::fixture_dir("javascript"), root);
            std::fs::create_dir(root.join("vendor")).unwrap();
            std::fs::write(root.join("vendor/bundle.js"), minified_bundle()).unwrap();
        },
        &[],
    );
    let plan = availability.resolve(
        "scip-typescript",
        real::plan(&checkout, "scip-typescript", "restricted", &[]),
    )?;
    let hash = plan["planSha256"].as_str().unwrap().to_owned();
    let output = real::producer_command(
        &checkout,
        "run",
        "scip-typescript",
        &["--trust", "restricted", "--plan-sha256", &hash],
    )
    .output()
    .unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "no JSON on stdout; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(reply["outcome"], "imported", "{reply}");
    let report = &reply["import"]["report"];
    let javascript = report["languages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|language| language["language"] == "javascript")
        .unwrap_or_else(|| panic!("no javascript report: {report}"));
    assert_eq!(
        (
            &javascript["complete"],
            &javascript["partial"],
            &javascript["failed"]
        ),
        (&2.into(), &1.into(), &0.into()),
        "{javascript}"
    );
    let reasons = &javascript["partialReasons"];
    assert_eq!(reasons["capped"], 1, "{reasons}");
    let listed = reasons["listed"].as_array().unwrap();
    let bundle: Vec<_> = listed
        .iter()
        .filter(|entry| entry["path"] == "vendor/bundle.js")
        .collect();
    assert_eq!(bundle.len(), 1, "{reasons}");
    assert_eq!(bundle[0]["diagnostic"], "document_cap_exceeded");
    assert_eq!(bundle[0]["reasons"]["capped"], true);
    assert!(
        listed
            .iter()
            .all(|entry| entry["path"] != "src/a.js" && entry["path"] != "src/b.js"),
        "the other documents import complete: {reasons}"
    );
    let claims: u64 = report["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|artifact| artifact["claims"].as_u64())
        .sum();
    assert!(claims > 0, "the other documents keep their facts: {report}");
    println!("E2E-EVIDENCE producer=scip-typescript bundle=document_cap_exceeded claims={claims}");
    Some(())
}

#[test]
fn scip_typescript_bundle_over_symbol_cap_imports_the_rest() {
    bundle_over_symbol_cap(Availability::SkipIfUnavailable);
}

#[test]
#[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
fn scip_typescript_bundle_over_symbol_cap_imports_the_rest_strict() {
    assert!(bundle_over_symbol_cap(Availability::Required).is_some());
}

mod omitted_python_context {
    use super::{Availability, real};
    use crate::callees::{callees, declared};
    use serde_json::{Value, json};
    use std::{
        ffi::OsString,
        fs,
        os::unix::fs::DirBuilderExt,
        sync::{Arc, atomic::AtomicBool},
    };
    use trellis::{
        indexer::{IndexOptions, index_workspace_bundle},
        model::{CancelFlag, IndexPin, SemanticStatus},
        producer::{TrustProfile, batch, exec, plan, profiles, state::StateDir, worktree},
        semantic_batch::{
            BatchCounters, BatchLimits, LookupBudget, StageInput, StageOwner,
            descriptor::{GenerationOrigin, GenerationTrust},
            stage_batch,
        },
        semantic_evidence::{Freshness, Target},
        semantic_import::{DestinationMutations, join_staged},
        store::Store,
    };

    pub(super) fn publish_native(
        store: &Store,
        options: &IndexOptions,
        cancel: &CancelFlag,
    ) -> IndexPin {
        let expected = store.index_baseline().unwrap();
        let (graph, native, capture) =
            index_workspace_bundle(options, store.root_id(), cancel, |_| {}).unwrap();
        let leader = store.publication_for_tests().unwrap();
        store
            .publish_native(&graph, &capture, &native, &leader, expected, cancel)
            .unwrap()
    }

    fn versions(store: &Store, pin: IndexPin) -> Vec<(String, i64)> {
        store
            .with_index_read_for_tests(|db| {
                let mut statement = db.prepare(
                    "SELECT path,vid FROM revision_documents WHERE revision_id=?1 AND language='python' ORDER BY path",
                )?;
                let rows = statement.query_map(
                    [format!("pin:v1:{}:{}", pin.index_generation, pin.index_revision)],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .unwrap()
    }

    fn run(availability: Availability) -> Option<()> {
        let temp = tempfile::Builder::new()
            .prefix("python-omitted-context-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = temp.path().join("checkout");
        fs::create_dir(&root).unwrap();
        let root = fs::canonicalize(root).unwrap();
        real::copy_tree(&real::fixture_dir("python"), &root);
        let requirements = b"# supplied producer input at P\n";
        fs::write(root.join("requirements.txt"), requirements).unwrap();
        let store = Store::open_for_tests(&temp.path().join("state"), &root).unwrap();
        let options = IndexOptions::new(root.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        let captured = publish_native(&store, &options, &cancel);

        let mut environment = serde_json::Map::new();
        for (name, value) in real::real_producer_env() {
            environment.insert(name, json!(value));
        }
        environment.insert("HOME".into(), json!(std::env::var("HOME").unwrap()));
        let request = plan::PlanRequest {
            version: 1,
            producer: "pyrefly".into(),
            trust_profile: TrustProfile::Restricted,
            limits: plan::LimitsRequest {
                timeout_secs: plan::DEFAULT_TIMEOUT_SECS,
                memory_mib: plan::DEFAULT_MEMORY_MIB,
            },
            executable: None,
            environment: serde_json::from_value(Value::Object(environment)).unwrap(),
            settings: Default::default(),
        };
        let prepared = match plan::prepare(&store, &request, None) {
            Ok(prepared) => prepared,
            Err(error) => {
                let error = format!("{error:#}");
                let (_, reason) = error
                    .split_once("producer_unavailable: ")
                    .unwrap_or_else(|| panic!("plan failed without typed unavailability: {error}"));
                availability.resolve("pyrefly", Err(reason.to_owned()))?;
                unreachable!("an unavailable required producer must fail, not continue");
            }
        };
        let (roots, identity) = store.state_topology();
        let state = StateDir::open(roots, identity).unwrap();
        let run_id = "0123456789abcdef0123456789abcdef";
        let dir = fs::canonicalize(state.create_run_dir(run_id).unwrap()).unwrap();
        let run_path = dir.to_str().unwrap();
        let planned = prepared.build(&store, None, run_path);
        assert_eq!(planned["trustProfile"], "restricted");
        assert!(
            planned["inputs"]["omitted"]
                .as_array()
                .unwrap()
                .iter()
                .any(|input| input["path"] == "pyproject.toml")
        );
        let rules = profiles::rules(&prepared.row);
        store
            .with_native_reader(captured, |reader| {
                worktree::materialize(reader, &rules, &dir, &cancel)
            })
            .unwrap();
        // The checkout's pyproject.toml is omitted; the generated one configures Pyrefly.
        assert_eq!(
            fs::read(dir.join("worktree/pyproject.toml")).unwrap(),
            profiles::PYREFLY_PROJECT_CONFIG
        );
        assert_eq!(
            fs::read(dir.join("worktree/requirements.txt")).unwrap(),
            requirements
        );
        for name in ["home", "tmp", "out", "logs"] {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(dir.join(name))
                .unwrap();
        }
        let command = profiles::command(
            &prepared.row,
            &prepared.resolution,
            &prepared.declared,
            None,
            &prepared.pin,
            &prepared.rules,
            run_path,
            prepared.limits.memory_mib,
        );
        worktree::write_bin_links(&dir, &command.bin_links).unwrap();
        let outcome = exec::spawn_producer(
            &exec::ProducerSpec {
                argv: command.argv.iter().map(OsString::from).collect(),
                cwd: dir.join("worktree"),
                env: command.env,
                artifact: dir.join(batch::ARTIFACT_PATH),
                log_dir: Some(dir.join("logs")),
                priority: exec::Priority::Inherited,
            },
            &plan::effective_limits(prepared.limits),
            &cancel,
            &mut exec::Hooks::default(),
        )
        .unwrap();
        assert_eq!(outcome.ending, exec::Ending::Exited, "{outcome:?}");
        assert!(
            outcome
                .diagnostics
                .exit
                .code
                .is_some_and(|code| profiles::exit_writes_index(&prepared.row, code)),
            "{outcome:?}"
        );
        let written = store
            .with_native_reader(captured, |reader| {
                batch::write_batch(
                    reader,
                    &batch::BatchSpec {
                        pin: &prepared.pin,
                        languages: &["python"],
                        workspace: &root,
                        dir: &dir,
                        generation: batch::run_generation(
                            &profiles::run_generation(&prepared.row, &prepared.resolution),
                            GenerationOrigin::TrellisRun,
                            run_id,
                        ),
                        snapshot: true,
                        delta: None,
                        nested: None,
                        expansions: None,
                    },
                )
            })
            .unwrap();
        let limits = BatchLimits::PRODUCTION;
        let mut admitted = stage_batch(
            &store,
            &StageInput::generated(&root, GenerationOrigin::TrellisRun, run_id, &dir).unwrap(),
            StageOwner {
                request_id: "omitted-python-context",
                incarnation: "omitted-python-context",
            },
            &written.descriptor,
            &written.descriptor_sha256,
            &limits,
            &mut BatchCounters::default(),
            &cancel,
        )
        .unwrap();
        let generation = admitted.descriptor().generation.as_ref().unwrap();
        assert_eq!(generation.origin, GenerationOrigin::TrellisRun);
        assert_eq!(generation.trust_profile, Some(GenerationTrust::Restricted));
        let joined = join_staged(
            &mut admitted,
            &store,
            captured,
            &limits,
            &mut LookupBudget::new(&limits),
            &mut BatchCounters::default(),
            DestinationMutations::default(),
            &cancel,
        )
        .unwrap();
        let prior = {
            let leader = store.publication_for_tests().unwrap();
            store
                .publish_semantic_batch(&joined, admitted.stage_mut(), captured, &leader, &cancel)
                .unwrap()
        };
        drop(admitted);
        let prior_semantic = store.semantic_at(prior).unwrap();
        assert!(!prior_semantic.provenance.is_empty());
        assert!(
            prior_semantic
                .provenance
                .iter()
                .all(|proof| proof.derived_from.is_some())
        );
        let raw = store.selected_raw_inputs_at(prior).unwrap();
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0].captured_pin, captured);
        assert_eq!(
            raw[0].descriptor.generation.as_ref().unwrap().origin,
            GenerationOrigin::TrellisRun
        );
        let prior_native = store.retained_native_snapshot_at(prior).unwrap();
        let welcome = prior_native
            .0
            .declarations
            .iter()
            .find(|declaration| {
                declaration.document.path == "pkg/b.py"
                    && declaration.name.as_deref() == Some("welcome")
            })
            .expect("real fixture has the welcome declaration");
        let before = callees(&store, prior, Some("pyrefly"), &welcome.syntax_id).unwrap();
        let (greet, bound) = before
            .rows()
            .filter_map(|(call, bound)| Some((call, bound?)))
            .find(|(_, bound)| declared(bound).is_some_and(|(_, path)| path == "pkg/a.py"))
            .expect("real Python evidence binds welcome's call to greet");
        let binding = &bound.binding;
        let proof = prior_semantic
            .provenance
            .iter()
            .find(|proof| proof.id == binding.provenance_id)
            .unwrap();
        assert_ne!(proof.freshness, Freshness::Stale);
        assert!(matches!(
            binding.declared_target.as_ref(),
            Some(Target::Internal { revision_id, .. })
                if revision_id == &prior_native.0.revision.id
        ));
        let prior_versions = versions(&store, prior);
        assert_eq!(prior_versions.len(), 3);
        let pyproject = fs::read_to_string(root.join("pyproject.toml")).unwrap();
        fs::write(
            root.join("pyproject.toml"),
            pyproject.replace("1.0.0", "1.0.1"),
        )
        .unwrap();
        let native = publish_native(&store, &options, &cancel);
        let current_native = store.retained_native_snapshot_at(native).unwrap();
        assert_ne!(native, prior);
        assert_ne!(current_native.0.revision.id, prior_native.0.revision.id);
        assert_ne!(
            current_native.0.revision.config_hash,
            prior_native.0.revision.config_hash
        );
        assert_ne!(
            current_native.0.revision.dependency_hash,
            prior_native.0.revision.dependency_hash
        );
        assert_eq!(versions(&store, native), prior_versions);
        assert_eq!(current_native.1, prior_native.1);
        println!(
            "B3-RED-READY real=pyrefly trust=restricted facts={} samePythonVids=true omittedPyprojectChanged=true",
            prior_semantic.provenance.len()
        );
        for coverage in prior_semantic
            .coverage
            .iter()
            .filter(|coverage| coverage.selected)
        {
            let projection = store
                .semantic_projection_at(native, "pyrefly", "python", &coverage.document_path)
                .unwrap()
                .unwrap();
            assert_eq!(
                projection.semantic_status,
                SemanticStatus::OlderBasis,
                "an omitted pyproject edit must not hide unchanged restricted-Python evidence: {}",
                coverage.document_path
            );
            assert_eq!(projection.current_pin, native);
            assert_eq!(projection.semantic_basis_pin, prior);
            assert_eq!(
                projection.basis_native_revision_id,
                prior_native.0.revision.id
            );
        }
        let after = callees(&store, native, Some("pyrefly"), &welcome.syntax_id).unwrap();
        let (_, Some(kept)) = after.rows().find(|(call, _)| call.id == greet.id).unwrap() else {
            panic!("the call keeps its binding");
        };
        assert_eq!(&kept.binding, binding);
        assert_eq!(kept.target_id, bound.target_id);
        assert_eq!(kept.provenance, *proof);
        assert_eq!(kept.historical_freshness, proof.freshness);
        assert_eq!(kept.effective_freshness, Freshness::PossiblyStale);
        let projection = kept.projection.as_ref().unwrap();
        assert_eq!(projection.semantic_status, SemanticStatus::OlderBasis);
        assert_eq!(projection.current_pin, native);
        assert_eq!(projection.semantic_basis_pin, prior);
        assert_eq!(
            projection.basis_native_revision_id,
            prior_native.0.revision.id
        );
        let (source_pin, source) = store.source_at("pkg/b.py", Some(native)).unwrap().unwrap();
        assert_eq!(source_pin, native);
        assert_eq!(
            source.text.as_bytes(),
            prior_native.1.get(&welcome.document).unwrap()
        );
        let (document, bytes) = store
            .native_source_at(native, &welcome.document)
            .unwrap()
            .unwrap();
        assert_eq!(document.revision_id, current_native.0.revision.id);
        assert_eq!(bytes, source.text.as_bytes());
        assert_eq!(store.semantic_at(prior).unwrap(), prior_semantic);
        assert_eq!(
            store.retained_native_snapshot_at(prior).unwrap(),
            prior_native
        );
        let retained_raw = store.selected_raw_inputs_at(native).unwrap();
        assert_eq!(retained_raw[0].batch_id, raw[0].batch_id);
        assert_eq!(retained_raw[0].descriptor, raw[0].descriptor);
        assert_eq!(retained_raw[0].captured_pin, captured);

        // Unlike omitted pyproject, this retained file was supplied to the producer.
        fs::write(
            root.join("requirements.txt"),
            b"# changed supplied input at N2\n",
        )
        .unwrap();
        let included = publish_native(&store, &options, &cancel);
        assert_eq!(versions(&store, included), prior_versions);
        let projection = store
            .semantic_projection_at(included, "pyrefly", "python", "pkg/b.py")
            .unwrap()
            .unwrap();
        assert_eq!(projection.semantic_status, SemanticStatus::CatchingUp);
        assert_eq!(projection.semantic_basis_pin, prior);
        let pending = callees(&store, included, Some("pyrefly"), &welcome.syntax_id).unwrap();
        assert!(
            pending
                .rows()
                .any(|(call, bound)| call.id == greet.id && bound.is_none())
        );
        assert!(pending.semantic.documents.iter().any(|document| {
            document.path == "pkg/b.py"
                && document.projection.semantic_status == SemanticStatus::CatchingUp
        }));
        assert_eq!(store.semantic_at(prior).unwrap(), prior_semantic);
        assert_eq!(
            store.retained_native_snapshot_at(prior).unwrap(),
            prior_native
        );
        assert_eq!(
            store
                .semantic_projection_at(native, "pyrefly", "python", "pkg/b.py")
                .unwrap()
                .unwrap()
                .semantic_status,
            SemanticStatus::OlderBasis
        );
        println!(
            "E2E-EVIDENCE producer=pyrefly trustProfile=restricted omitted=pyproject.toml included=requirements.txt basis={prior:?} native={native:?} olderBasis=true effectiveFreshness=possiblyStale includedChange=catchingUp"
        );
        Some(())
    }

    #[test]
    fn pyrefly_restricted_omitted_context_keeps_older_basis() {
        run(Availability::SkipIfUnavailable);
    }

    #[test]
    #[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
    fn pyrefly_restricted_omitted_context_keeps_older_basis_strict() {
        assert!(run(Availability::Required).is_some());
    }
}

/// #717: in the trusted profile the plan reads Pyrefly's `--report-scip-project-name` and
/// `--report-scip-project-version` from the fixture's `pyproject.toml`, and the pinned Pyrefly
/// names the fixture's own symbols with them. An override replaces the derived name. #1506: an
/// editable install of the checkout in the declared `python3`'s virtual environment, with a
/// stale distribution version, does not rename them.
mod python_project_settings {
    use super::{Availability, omitted_python_context::publish_native, real};
    use protobuf::Message;
    use serde_json::{Value, json};
    use std::{
        ffi::OsString,
        fs,
        os::unix::fs::DirBuilderExt,
        sync::{Arc, atomic::AtomicBool},
    };
    use trellis::{
        indexer::IndexOptions,
        producer::{
            TrustProfile, batch, exec, plan, profiles, settings::Overrides, state::StateDir,
            worktree,
        },
        store::Store,
    };

    /// The package prefixes of the symbols Pyrefly gives the fixture's `pkg/a.py` and of the
    /// `greet` reference in `pkg/b.py`, with the plan's settings, or `None` after the typed skip.
    /// With `editable`, the checkout holds a virtual environment with an editable install of
    /// itself, whose `python3` the declared `PATH` names first.
    fn package(
        availability: Availability,
        overrides: Overrides,
        editable: bool,
    ) -> Option<(String, String, Value)> {
        let temp = tempfile::Builder::new()
            .prefix("python-project-settings-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = temp.path().join("checkout");
        fs::create_dir(&root).unwrap();
        let root = fs::canonicalize(root).unwrap();
        real::copy_tree(&real::fixture_dir("python"), &root);
        if editable {
            editable_install(&root);
        }
        let store = Store::open_for_tests(&temp.path().join("state"), &root).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let captured = publish_native(&store, &IndexOptions::new(root.clone()), &cancel);
        let mut environment = serde_json::Map::new();
        for (name, value) in real::real_producer_env() {
            let value = match name.as_str() {
                "PATH" if editable => format!("{}:{value}", root.join(".venv/bin").display()),
                _ => value,
            };
            environment.insert(name, json!(value));
        }
        environment.insert("HOME".into(), json!(std::env::var("HOME").unwrap()));
        let request = plan::PlanRequest {
            version: 1,
            producer: "pyrefly".into(),
            trust_profile: TrustProfile::Trusted,
            limits: plan::LimitsRequest {
                timeout_secs: plan::DEFAULT_TIMEOUT_SECS,
                memory_mib: plan::DEFAULT_MEMORY_MIB,
            },
            executable: None,
            environment: serde_json::from_value(Value::Object(environment)).unwrap(),
            settings: overrides,
        };
        let prepared = match plan::prepare(&store, &request, None) {
            Ok(prepared) => prepared,
            Err(error) => {
                let error = format!("{error:#}");
                let (_, reason) = error
                    .split_once("producer_unavailable: ")
                    .unwrap_or_else(|| panic!("plan failed without typed unavailability: {error}"));
                availability.resolve("pyrefly", Err(reason.to_owned()))?;
                unreachable!("an unavailable required producer must fail, not continue");
            }
        };
        let (roots, identity) = store.state_topology();
        let state = StateDir::open(roots, identity).unwrap();
        let run_id = "0123456789abcdef0123456789abcde7";
        let dir = fs::canonicalize(state.create_run_dir(run_id).unwrap()).unwrap();
        let run_path = dir.to_str().unwrap();
        let planned = prepared.build(&store, None, run_path);
        store
            .with_native_reader(captured, |reader| {
                worktree::materialize(reader, &prepared.rules, &dir, &cancel)
            })
            .unwrap();
        for name in ["home", "tmp", "out", "logs"] {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(dir.join(name))
                .unwrap();
        }
        let command = profiles::command(
            &prepared.row,
            &prepared.resolution,
            &prepared.declared,
            None,
            &prepared.pin,
            &prepared.rules,
            run_path,
            prepared.limits.memory_mib,
        );
        worktree::write_bin_links(&dir, &command.bin_links).unwrap();
        let outcome = exec::spawn_producer(
            &exec::ProducerSpec {
                argv: command.argv.iter().map(OsString::from).collect(),
                cwd: dir.join("worktree"),
                env: command.env,
                artifact: dir.join(batch::ARTIFACT_PATH),
                log_dir: Some(dir.join("logs")),
                priority: exec::Priority::Inherited,
            },
            &plan::effective_limits(prepared.limits),
            &cancel,
            &mut exec::Hooks::default(),
        )
        .unwrap();
        assert_eq!(outcome.ending, exec::Ending::Exited, "{outcome:?}");
        assert!(
            outcome
                .diagnostics
                .exit
                .code
                .is_some_and(|code| profiles::exit_writes_index(&prepared.row, code)),
            "{outcome:?}"
        );
        let index = scip::types::Index::parse_from_bytes(
            &fs::read(dir.join(batch::ARTIFACT_PATH)).unwrap(),
        )
        .unwrap();
        let document = index
            .documents
            .iter()
            .find(|document| document.relative_path == "pkg/a.py")
            .expect("pkg/a.py is indexed");
        let symbol = document
            .occurrences
            .iter()
            .map(|occurrence| occurrence.symbol.as_str())
            .find(|symbol| symbol.contains("`pkg.a`/"))
            .expect("a pkg.a symbol");
        let package = |symbol: &str| symbol.split(' ').take(4).collect::<Vec<_>>().join(" ");
        let reference = index
            .documents
            .iter()
            .find(|document| document.relative_path == "pkg/b.py")
            .expect("pkg/b.py is indexed")
            .occurrences
            .iter()
            .find(|occurrence| {
                occurrence.symbol_roles & 1 == 0 && occurrence.symbol.ends_with("/greet().")
            })
            .expect("pkg/b.py references greet")
            .symbol
            .clone();
        Some((package(symbol), package(&reference), planned))
    }

    /// A virtual environment in the checkout, as `pip install -e .` leaves it: a `.pth` that
    /// puts the checkout on `sys.path`, and the project's distribution at a stale version
    /// naming `pkg` as its top-level module. Its `python3` is never run.
    fn editable_install(root: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        let venv = root.join(".venv");
        let site = venv.join("lib/python3.12/site-packages");
        let dist = site.join("trellis_producer_fixture_py-0.0.1.dist-info");
        fs::create_dir_all(&dist).unwrap();
        fs::create_dir_all(venv.join("bin")).unwrap();
        fs::write(venv.join("pyvenv.cfg"), "version_info = 3.12.4\n").unwrap();
        let python = venv.join("bin/python3");
        fs::write(&python, "#!/bin/sh\nexit 97\n").unwrap();
        fs::set_permissions(&python, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            site.join("_trellis_producer_fixture_py.pth"),
            format!("{}\n", root.display()),
        )
        .unwrap();
        fs::write(
            dist.join("METADATA"),
            "Metadata-Version: 2.1\nName: trellis-producer-fixture-py\nVersion: 0.0.1\n",
        )
        .unwrap();
        fs::write(dist.join("top_level.txt"), "pkg\n").unwrap();
        fs::write(
            dist.join("RECORD"),
            "_trellis_producer_fixture_py.pth,,\ntrellis_producer_fixture_py-0.0.1.dist-info/METADATA,,\n",
        )
        .unwrap();
    }

    fn setting<'a>(plan: &'a Value, name: &str) -> &'a Value {
        plan["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|setting| setting["name"] == name)
            .unwrap()
    }

    fn check(availability: Availability) -> Option<String> {
        let (derived, _, plan) = package(availability, Overrides::default(), false)?;
        assert_eq!(setting(&plan, "python.projectName")["source"], "project");
        assert_eq!(
            setting(&plan, "python.projectName")["value"],
            "trellis-producer-fixture-py"
        );
        assert_eq!(setting(&plan, "python.projectVersion")["value"], "1.0.0");
        assert_eq!(
            derived,
            "scip-python python trellis-producer-fixture-py 1.0.0"
        );
        // Negative control: the override, not the file, names the package.
        let (overridden, _, plan) = package(
            availability,
            Overrides {
                python_project_name: Some("given-name".into()),
                ..Overrides::default()
            },
            false,
        )?;
        assert_eq!(setting(&plan, "python.projectName")["source"], "override");
        assert_eq!(overridden, "scip-python python given-name 1.0.0");
        let line = format!(
            "E2E-EVIDENCE producer=pyrefly trustProfile=trusted derivedPackage={derived:?} overriddenPackage={overridden:?}"
        );
        println!("{line}");
        Some(line)
    }

    #[test]
    fn pyrefly_trusted_uses_the_pyproject_project() {
        check(Availability::SkipIfUnavailable);
    }

    #[test]
    #[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
    fn pyrefly_trusted_uses_the_pyproject_project_strict() {
        assert!(check(Availability::Required).is_some());
    }

    /// #1506: the plan names the venv's site-packages and no interpreter is queried, so the
    /// editable install's `.pth` is not followed: the definitions and the cross-module reference
    /// name the project, not the stale installed distribution.
    fn check_editable(availability: Availability) -> Option<String> {
        let (defined, referenced, plan) = package(availability, Overrides::default(), true)?;
        let argv = plan["command"]["argv"].as_array().unwrap();
        let site = argv
            .iter()
            .position(|arg| arg == "--site-package-path")
            .expect("the venv's site-packages is named");
        assert!(
            argv[site + 1]
                .as_str()
                .unwrap()
                .ends_with("/.venv/lib/python3.12/site-packages"),
            "{argv:?}"
        );
        assert!(
            argv.contains(&json!("--skip-interpreter-query")),
            "{argv:?}"
        );
        let project = "scip-python python trellis-producer-fixture-py 1.0.0";
        assert_eq!(defined, project);
        assert_eq!(referenced, project);
        let line = format!(
            "E2E-EVIDENCE producer=pyrefly trustProfile=trusted editableInstall=true definedPackage={defined:?} referencePackage={referenced:?}"
        );
        println!("{line}");
        Some(line)
    }

    #[test]
    fn pyrefly_editable_install_names_project_symbols_as_the_project() {
        check_editable(Availability::SkipIfUnavailable);
    }

    #[test]
    #[ignore = "strict real-producer evidence: fails when the producer is unavailable"]
    fn pyrefly_editable_install_names_project_symbols_as_the_project_strict() {
        assert!(check_editable(Availability::Required).is_some());
    }
}
