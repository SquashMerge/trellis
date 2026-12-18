//! Package-level evidence only. This does not inspect installed libraries or bind members.
use super::work::Work;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use crate::architecture_inputs::ManifestInput;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalIdentity {
    pub kind: ExternalKind,
    pub source_set_id: String,
    pub language: String,
    pub package: String,
    pub standard_library: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ExternalKind {
    #[serde(rename = "externalPackage")]
    ExternalPackage,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalPackage {
    pub identity: ExternalIdentity,
    pub ecosystem: &'static str,
    pub evidence: Vec<ExternalEvidence>,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ExternalEvidence {
    Manifest {
        source_set_id: String,
        native_revision_id: String,
        dependency_hash: String,
        path: String,
        content_hash: String,
        import_root: String,
        section: String,
        key: String,
        version_constraint: Option<String>,
    },
    StandardLibraryCatalog {
        catalog: &'static str,
        entry: String,
    },
}

// Exact OpenJDK 25 GA public javax exports; provenance: docs/java-standard-library-catalog.md.
const JDK_JAVAX_PACKAGES: &[&str] = &[
    "javax.accessibility",
    "javax.annotation.processing",
    "javax.crypto",
    "javax.crypto.interfaces",
    "javax.crypto.spec",
    "javax.imageio",
    "javax.imageio.event",
    "javax.imageio.metadata",
    "javax.imageio.plugins.bmp",
    "javax.imageio.plugins.jpeg",
    "javax.imageio.plugins.tiff",
    "javax.imageio.spi",
    "javax.imageio.stream",
    "javax.lang.model",
    "javax.lang.model.element",
    "javax.lang.model.type",
    "javax.lang.model.util",
    "javax.management",
    "javax.management.loading",
    "javax.management.modelmbean",
    "javax.management.monitor",
    "javax.management.openmbean",
    "javax.management.relation",
    "javax.management.remote",
    "javax.management.remote.rmi",
    "javax.management.timer",
    "javax.naming",
    "javax.naming.directory",
    "javax.naming.event",
    "javax.naming.ldap",
    "javax.naming.ldap.spi",
    "javax.naming.spi",
    "javax.net",
    "javax.net.ssl",
    "javax.print",
    "javax.print.attribute",
    "javax.print.attribute.standard",
    "javax.print.event",
    "javax.rmi.ssl",
    "javax.script",
    "javax.security.auth",
    "javax.security.auth.callback",
    "javax.security.auth.kerberos",
    "javax.security.auth.login",
    "javax.security.auth.spi",
    "javax.security.auth.x500",
    "javax.security.cert",
    "javax.security.sasl",
    "javax.smartcardio",
    "javax.sound",
    "javax.sound.midi",
    "javax.sound.midi.spi",
    "javax.sound.sampled",
    "javax.sound.sampled.spi",
    "javax.sql",
    "javax.sql.rowset",
    "javax.sql.rowset.serial",
    "javax.sql.rowset.spi",
    "javax.swing",
    "javax.swing.border",
    "javax.swing.colorchooser",
    "javax.swing.event",
    "javax.swing.filechooser",
    "javax.swing.plaf",
    "javax.swing.plaf.basic",
    "javax.swing.plaf.metal",
    "javax.swing.plaf.multi",
    "javax.swing.plaf.nimbus",
    "javax.swing.plaf.synth",
    "javax.swing.table",
    "javax.swing.text",
    "javax.swing.text.html",
    "javax.swing.text.html.parser",
    "javax.swing.text.rtf",
    "javax.swing.tree",
    "javax.swing.undo",
    "javax.tools",
    "javax.transaction.xa",
    "javax.xml",
    "javax.xml.catalog",
    "javax.xml.crypto",
    "javax.xml.crypto.dom",
    "javax.xml.crypto.dsig",
    "javax.xml.crypto.dsig.dom",
    "javax.xml.crypto.dsig.keyinfo",
    "javax.xml.crypto.dsig.spec",
    "javax.xml.datatype",
    "javax.xml.namespace",
    "javax.xml.parsers",
    "javax.xml.stream",
    "javax.xml.stream.events",
    "javax.xml.stream.util",
    "javax.xml.transform",
    "javax.xml.transform.dom",
    "javax.xml.transform.sax",
    "javax.xml.transform.stax",
    "javax.xml.transform.stream",
    "javax.xml.validation",
    "javax.xml.xpath",
];

/// Reviewed Java family labels, not proof of members or selected-JDK availability.
/// The caller proves the containing package and local precedence before requesting a label.
pub fn java_standard_library(source_set_id: &str, package_path: &str) -> Option<ExternalPackage> {
    let import_root = package_path.split('.').next()?;
    match import_root {
        "java" => {}
        "javax" if JDK_JAVAX_PACKAGES.binary_search(&package_path).is_ok() => {}
        _ => return None,
    }
    Some(ExternalPackage {
        identity: ExternalIdentity {
            kind: ExternalKind::ExternalPackage,
            source_set_id: source_set_id.into(),
            language: "java".into(),
            package: import_root.into(),
            standard_library: true,
        },
        ecosystem: "java",
        evidence: vec![ExternalEvidence::StandardLibraryCatalog {
            catalog: "java-standard-library:v2",
            entry: import_root.into(),
        }],
    })
}

// Exact CPython v3.12.0 sys.stdlib_module_names; provenance: docs/python-standard-library-catalog.md.
const PYTHON_STDLIB_ROOTS: &[&str] = &[
    "__future__",
    "_abc",
    "_aix_support",
    "_ast",
    "_asyncio",
    "_bisect",
    "_blake2",
    "_bz2",
    "_codecs",
    "_codecs_cn",
    "_codecs_hk",
    "_codecs_iso2022",
    "_codecs_jp",
    "_codecs_kr",
    "_codecs_tw",
    "_collections",
    "_collections_abc",
    "_compat_pickle",
    "_compression",
    "_contextvars",
    "_crypt",
    "_csv",
    "_ctypes",
    "_curses",
    "_curses_panel",
    "_datetime",
    "_dbm",
    "_decimal",
    "_elementtree",
    "_frozen_importlib",
    "_frozen_importlib_external",
    "_functools",
    "_gdbm",
    "_hashlib",
    "_heapq",
    "_imp",
    "_io",
    "_json",
    "_locale",
    "_lsprof",
    "_lzma",
    "_markupbase",
    "_md5",
    "_msi",
    "_multibytecodec",
    "_multiprocessing",
    "_opcode",
    "_operator",
    "_osx_support",
    "_overlapped",
    "_pickle",
    "_posixshmem",
    "_posixsubprocess",
    "_py_abc",
    "_pydatetime",
    "_pydecimal",
    "_pyio",
    "_pylong",
    "_queue",
    "_random",
    "_scproxy",
    "_sha1",
    "_sha2",
    "_sha3",
    "_signal",
    "_sitebuiltins",
    "_socket",
    "_sqlite3",
    "_sre",
    "_ssl",
    "_stat",
    "_statistics",
    "_string",
    "_strptime",
    "_struct",
    "_symtable",
    "_thread",
    "_threading_local",
    "_tkinter",
    "_tokenize",
    "_tracemalloc",
    "_typing",
    "_uuid",
    "_warnings",
    "_weakref",
    "_weakrefset",
    "_winapi",
    "_zoneinfo",
    "abc",
    "aifc",
    "antigravity",
    "argparse",
    "array",
    "ast",
    "asyncio",
    "atexit",
    "audioop",
    "base64",
    "bdb",
    "binascii",
    "bisect",
    "builtins",
    "bz2",
    "cProfile",
    "calendar",
    "cgi",
    "cgitb",
    "chunk",
    "cmath",
    "cmd",
    "code",
    "codecs",
    "codeop",
    "collections",
    "colorsys",
    "compileall",
    "concurrent",
    "configparser",
    "contextlib",
    "contextvars",
    "copy",
    "copyreg",
    "crypt",
    "csv",
    "ctypes",
    "curses",
    "dataclasses",
    "datetime",
    "dbm",
    "decimal",
    "difflib",
    "dis",
    "doctest",
    "email",
    "encodings",
    "ensurepip",
    "enum",
    "errno",
    "faulthandler",
    "fcntl",
    "filecmp",
    "fileinput",
    "fnmatch",
    "fractions",
    "ftplib",
    "functools",
    "gc",
    "genericpath",
    "getopt",
    "getpass",
    "gettext",
    "glob",
    "graphlib",
    "grp",
    "gzip",
    "hashlib",
    "heapq",
    "hmac",
    "html",
    "http",
    "idlelib",
    "imaplib",
    "imghdr",
    "importlib",
    "inspect",
    "io",
    "ipaddress",
    "itertools",
    "json",
    "keyword",
    "lib2to3",
    "linecache",
    "locale",
    "logging",
    "lzma",
    "mailbox",
    "mailcap",
    "marshal",
    "math",
    "mimetypes",
    "mmap",
    "modulefinder",
    "msilib",
    "msvcrt",
    "multiprocessing",
    "netrc",
    "nis",
    "nntplib",
    "nt",
    "ntpath",
    "nturl2path",
    "numbers",
    "opcode",
    "operator",
    "optparse",
    "os",
    "ossaudiodev",
    "pathlib",
    "pdb",
    "pickle",
    "pickletools",
    "pipes",
    "pkgutil",
    "platform",
    "plistlib",
    "poplib",
    "posix",
    "posixpath",
    "pprint",
    "profile",
    "pstats",
    "pty",
    "pwd",
    "py_compile",
    "pyclbr",
    "pydoc",
    "pydoc_data",
    "pyexpat",
    "queue",
    "quopri",
    "random",
    "re",
    "readline",
    "reprlib",
    "resource",
    "rlcompleter",
    "runpy",
    "sched",
    "secrets",
    "select",
    "selectors",
    "shelve",
    "shlex",
    "shutil",
    "signal",
    "site",
    "smtplib",
    "sndhdr",
    "socket",
    "socketserver",
    "spwd",
    "sqlite3",
    "sre_compile",
    "sre_constants",
    "sre_parse",
    "ssl",
    "stat",
    "statistics",
    "string",
    "stringprep",
    "struct",
    "subprocess",
    "sunau",
    "symtable",
    "sys",
    "sysconfig",
    "syslog",
    "tabnanny",
    "tarfile",
    "telnetlib",
    "tempfile",
    "termios",
    "textwrap",
    "this",
    "threading",
    "time",
    "timeit",
    "tkinter",
    "token",
    "tokenize",
    "tomllib",
    "trace",
    "traceback",
    "tracemalloc",
    "tty",
    "turtle",
    "turtledemo",
    "types",
    "typing",
    "unicodedata",
    "unittest",
    "urllib",
    "uu",
    "uuid",
    "venv",
    "warnings",
    "wave",
    "weakref",
    "webbrowser",
    "winreg",
    "winsound",
    "wsgiref",
    "xdrlib",
    "xml",
    "xmlrpc",
    "zipapp",
    "zipfile",
    "zipimport",
    "zlib",
    "zoneinfo",
];

/// Cross-platform CPython v3.12.0 root labels, including disabled/platform-specific modules.
/// This does not prove installation, submodule or member availability.
/// The caller proves local precedence and charges work before requesting a label.
pub fn python_standard_library(source_set_id: &str, import_root: &str) -> Option<ExternalPackage> {
    if PYTHON_STDLIB_ROOTS.binary_search(&import_root).is_err() {
        return None;
    }
    Some(ExternalPackage {
        identity: ExternalIdentity {
            kind: ExternalKind::ExternalPackage,
            source_set_id: source_set_id.into(),
            language: "python".into(),
            package: import_root.into(),
            standard_library: true,
        },
        ecosystem: "python",
        evidence: vec![ExternalEvidence::StandardLibraryCatalog {
            catalog: "python-standard-library:v2",
            entry: import_root.into(),
        }],
    })
}

/// Canonical selector spellings, not proof that a package or library is available.
pub fn valid_package(language: &str, package: &str, standard_library: bool) -> bool {
    if standard_library {
        return match language {
            "rust" => matches!(package, "std" | "core" | "alloc"),
            "java" => matches!(package, "java" | "javax"),
            "python" => identifier(package),
            // Node's `_http_agent` family keeps its one leading underscore.
            "javascript" | "typescript" => npm_part(package.strip_prefix('_').unwrap_or(package)),
            _ => false,
        };
    }
    match language {
        "rust" => {
            package
                .as_bytes()
                .first()
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
                && package
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        }
        "java" => {
            let mut parts = package.split(':');
            let group = parts.next().unwrap_or_default();
            let artifact = parts.next().unwrap_or_default();
            parts.next().is_none() && coordinate(group) && coordinate(artifact)
        }
        "python" => {
            !package.is_empty()
                && package
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && package
                    .as_bytes()
                    .last()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && package
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
                && !package.contains("--")
        }
        "javascript" | "typescript" => match package.strip_prefix('@') {
            Some(scoped) => scoped
                .split_once('/')
                .is_some_and(|(scope, name)| npm_part(scope) && npm_part(name)),
            None => npm_part(package),
        },
        _ => false,
    }
}
fn identifier(value: &str) -> bool {
    value
        .as_bytes()
        .first()
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
fn coordinate(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}
fn npm_part(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with(['.', '_'])
        && value.bytes().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
        })
}

// Every public builtin ID at Node v22.23.5, with whether it needs the `node:` scheme.
// Source pin and provenance: docs/node-standard-library-catalog.md.
const NODE_BUILTIN_IDS: &[(&str, bool)] = &[
    ("_http_agent", false),
    ("_http_client", false),
    ("_http_common", false),
    ("_http_incoming", false),
    ("_http_outgoing", false),
    ("_http_server", false),
    ("_stream_duplex", false),
    ("_stream_passthrough", false),
    ("_stream_readable", false),
    ("_stream_transform", false),
    ("_stream_wrap", false),
    ("_stream_writable", false),
    ("_tls_common", false),
    ("_tls_wrap", false),
    ("assert", false),
    ("assert/strict", false),
    ("async_hooks", false),
    ("buffer", false),
    ("child_process", false),
    ("cluster", false),
    ("console", false),
    ("constants", false),
    ("crypto", false),
    ("dgram", false),
    ("diagnostics_channel", false),
    ("dns", false),
    ("dns/promises", false),
    ("domain", false),
    ("events", false),
    ("fs", false),
    ("fs/promises", false),
    ("http", false),
    ("http2", false),
    ("https", false),
    ("inspector", false),
    ("inspector/promises", false),
    ("module", false),
    ("net", false),
    ("os", false),
    ("path", false),
    ("path/posix", false),
    ("path/win32", false),
    ("perf_hooks", false),
    ("process", false),
    ("punycode", false),
    ("querystring", false),
    ("readline", false),
    ("readline/promises", false),
    ("repl", false),
    ("sea", true),
    ("sqlite", true),
    ("stream", false),
    ("stream/consumers", false),
    ("stream/promises", false),
    ("stream/web", false),
    ("string_decoder", false),
    ("sys", false),
    ("test", true),
    ("test/reporters", true),
    ("timers", false),
    ("timers/promises", false),
    ("tls", false),
    ("trace_events", false),
    ("tty", false),
    ("url", false),
    ("util", false),
    ("util/types", false),
    ("v8", false),
    ("vm", false),
    ("wasi", false),
    ("worker_threads", false),
    ("zlib", false),
];

/// Exact reviewed labels only. The caller charges lookup and descriptor allocation.
pub fn node_standard_library(
    source_set_id: &str,
    specifier: &str,
    language: &str,
) -> Option<ExternalPackage> {
    let root = node_root(specifier)?;
    Some(ExternalPackage {
        identity: ExternalIdentity {
            kind: ExternalKind::ExternalPackage,
            source_set_id: source_set_id.into(),
            language: language.into(),
            package: root.into(),
            standard_library: true,
        },
        ecosystem: "node",
        evidence: vec![ExternalEvidence::StandardLibraryCatalog {
            catalog: "node-standard-library:v2",
            entry: root.into(),
        }],
    })
}

/// Whether `root` is the first segment of a builtin Node loads without `node:`. Such a root
/// and all its subpaths block npm inference, so `http/fake` stays unknown.
fn node_bare_root(root: &str) -> bool {
    NODE_BUILTIN_IDS
        .iter()
        .any(|(id, scheme_only)| !scheme_only && id.split('/').next() == Some(root))
}

/// The catalog entry of an exact builtin specifier: a public ID behind `node:`, or one
/// without it that Node also loads bare. The entry is the ID's first segment.
fn node_root(specifier: &str) -> Option<&'static str> {
    let (id, scheme) = match specifier.strip_prefix("node:") {
        Some(id) => (id, true),
        None => (specifier, false),
    };
    let at = NODE_BUILTIN_IDS
        .binary_search_by(|(known, _)| known.cmp(&id))
        .ok()?;
    let (known, scheme_only) = NODE_BUILTIN_IDS[at];
    (scheme || !scheme_only).then(|| known.split('/').next().unwrap_or(known))
}

const NPM_SECTIONS: &[&str] = &[
    "dependencies",
    "devDependencies",
    "optionalDependencies",
    "peerDependencies",
];

// Only relevant objects are retained. Their duplicate keys must not become last-wins maps.
#[derive(Default)]
struct NpmManifest {
    name: Option<String>,
    workspaces: bool,
    sections: BTreeMap<String, NpmSection>,
}
struct NpmSection(BTreeMap<String, serde_json::Value>);
impl<'de> Deserialize<'de> for NpmSection {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct SectionVisitor;
        impl<'de> serde::de::Visitor<'de> for SectionVisitor {
            type Value = NpmSection;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a dependency object with unique keys")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut entries = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, serde_json::Value>()? {
                    if entries.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom("duplicate dependency key"));
                    }
                }
                Ok(NpmSection(entries))
            }
        }
        deserializer.deserialize_map(SectionVisitor)
    }
}
impl<'de> Deserialize<'de> for NpmManifest {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct ManifestVisitor;
        impl<'de> serde::de::Visitor<'de> for ManifestVisitor {
            type Value = NpmManifest;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a package manifest with unique relevant fields")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut result = NpmManifest::default();
                let mut seen = std::collections::BTreeSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if NPM_SECTIONS.contains(&key.as_str())
                        || matches!(key.as_str(), "name" | "workspaces")
                    {
                        if !seen.insert(key.clone()) {
                            return Err(serde::de::Error::custom(
                                "duplicate relevant manifest field",
                            ));
                        }
                        match key.as_str() {
                            "name" => result.name = Some(map.next_value()?),
                            "workspaces" => {
                                map.next_value::<serde::de::IgnoredAny>()?;
                                result.workspaces = true;
                            }
                            _ => {
                                result.sections.insert(key, map.next_value()?);
                            }
                        }
                    } else {
                        map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(result)
            }
        }
        deserializer.deserialize_map(ManifestVisitor)
    }
}

/// The npm declarations of one captured `package.json`, or `None` when it supplies none.
type NpmBindings = Option<BTreeMap<String, Option<ExternalPackage>>>;

#[derive(Default)]
pub struct JavascriptPackages {
    /// Per source set, every captured `package.json` by its directory (`""` is the root).
    manifests: BTreeMap<String, BTreeMap<String, NpmBindings>>,
}
impl JavascriptPackages {
    /// Reads each captured `package.json` outside `node_modules` (#1088). A workspace
    /// member's manifest, or any nested one when the workspace config is unreadable,
    /// supplies no npm labels (#773).
    pub(super) fn new(
        manifests: &[ManifestInput],
        workspaces: &super::js_workspace::Workspaces,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let mut result = Self::default();
        let mut seen = std::collections::BTreeSet::new();
        for manifest in manifests {
            super::owner_step(work, check)?;
            let dir = if manifest.path == "package.json" {
                ""
            } else if let Some(dir) = manifest.path.strip_suffix("/package.json") {
                dir
            } else {
                continue;
            };
            ensure!(
                seen.insert((&manifest.source_set_id, &manifest.path)),
                "store_unavailable: duplicate architecture package manifest"
            );
            ensure!(
                manifest.bytes.is_some() == manifest.content_hash.is_some(),
                "store_unavailable: architecture manifest content"
            );
            let Some(bytes) = &manifest.bytes else {
                continue;
            };
            let blocked = dir.split('/').any(|part| part == "node_modules")
                || (!dir.is_empty() && workspaces.may_be_member(&manifest.source_set_id, dir));
            let bindings = if blocked {
                None
            } else {
                npm_bindings(manifest, bytes, work, check)?
            };
            result
                .manifests
                .entry(manifest.source_set_id.clone())
                .or_default()
                .insert(dir.to_owned(), bindings);
        }
        Ok(result)
    }

    /// A declaration in the `package.json` nearest the importing `path`, never
    /// node_modules/member/export-map resolution.
    /// Call only for supported static syntax after local/context checks and work charging.
    /// The identity carries the importing document's `language`: JavaScript and
    /// TypeScript share the npm patterns, not the identity.
    pub fn resolve(
        &self,
        source_set_id: &str,
        path: &str,
        specifier: &str,
        language: &str,
    ) -> Option<ExternalPackage> {
        if let Some(package) = node_standard_library(source_set_id, specifier, language) {
            return Some(package);
        }
        let mut package = self.binding(source_set_id, path, specifier).cloned()?;
        package.identity.language = language.into();
        Some(package)
    }

    /// Borrow-only size of owned evidence copied by resolve, including misses.
    /// The caller charges this to the shared budget and checks cancellation first.
    pub fn resolution_work(
        &self,
        source_set_id: &str,
        path: &str,
        specifier: &str,
        language: &str,
    ) -> usize {
        if let Some(root) = node_root(specifier) {
            return 1usize
                .saturating_add(source_set_id.len())
                .saturating_add(language.len())
                .saturating_add(root.len().saturating_mul(2));
        }
        // The walk to the nearest manifest compares at most the importer's path.
        let walk = 1usize.saturating_add(path.len());
        let Some(package) = self.binding(source_set_id, path, specifier) else {
            return walk;
        };
        let mut size = walk
            .saturating_add(package.identity.source_set_id.len())
            .saturating_add(language.len())
            .saturating_add(package.identity.package.len());
        for evidence in &package.evidence {
            if let ExternalEvidence::Manifest {
                source_set_id,
                native_revision_id,
                dependency_hash,
                path,
                content_hash,
                import_root,
                section,
                key,
                version_constraint,
            } = evidence
            {
                for value in [
                    source_set_id,
                    native_revision_id,
                    dependency_hash,
                    path,
                    content_hash,
                    import_root,
                    section,
                    key,
                ] {
                    size = size.saturating_add(value.len());
                }
                size = size.saturating_add(version_constraint.as_ref().map_or(0, String::len));
            }
        }
        size
    }

    fn binding(
        &self,
        source_set_id: &str,
        path: &str,
        specifier: &str,
    ) -> Option<&ExternalPackage> {
        if specifier.starts_with("node:") || path.split('/').any(|part| part == "node_modules") {
            return None;
        }
        let root = npm_root(specifier)?;
        if node_bare_root(root) {
            return None;
        }
        // Only the nearest manifest counts: one that does not declare `root`, or that
        // supplies no labels, leaves it unknown rather than deferring to an outer one.
        let manifests = self.manifests.get(source_set_id)?;
        let mut dir = path;
        let nearest = loop {
            dir = dir.rfind('/').map_or("", |at| &dir[..at]);
            if let Some(found) = manifests.get(dir) {
                break found;
            }
            if dir.is_empty() {
                return None;
            }
        };
        nearest.as_ref()?.get(root)?.as_ref()
    }
}

/// One manifest's supported npm declarations; malformed or workspace-root proof is `None`.
fn npm_bindings(
    manifest: &ManifestInput,
    bytes: &[u8],
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<NpmBindings> {
    ensure!(
        work.charge(bytes.len()),
        "bounded_work: reference manifest parsing"
    );
    check()?;
    let parsed = serde_json::from_slice::<NpmManifest>(bytes);
    check()?;
    let Ok(parsed) = parsed else {
        return Ok(None);
    };
    if parsed.workspaces {
        return Ok(None);
    }
    let mut bindings = BTreeMap::<String, Option<ExternalPackage>>::new();
    for (section, entries) in parsed.sections {
        for (key, value) in entries.0 {
            super::owner_step(work, check)?;
            if !valid_package("javascript", &key, false) {
                continue;
            }
            let version = value.as_str().filter(|value| npm_constraint(value));
            let version = version.filter(|_| parsed.name.as_deref() != Some(key.as_str()));
            if let Some(version) = version {
                let allocation = manifest
                    .source_set_id
                    .len()
                    .saturating_mul(2)
                    .saturating_add(manifest.native_revision_id.len())
                    .saturating_add(manifest.dependency_hash.len())
                    .saturating_add(manifest.path.len())
                    .saturating_add(manifest.content_hash.as_ref().map_or(0, String::len))
                    .saturating_add(key.len().saturating_mul(3))
                    .saturating_add(section.len())
                    .saturating_add(version.len())
                    .saturating_add("javascript".len());
                ensure!(
                    work.charge(allocation),
                    "bounded_work: reference package evidence"
                );
                check()?;
            }
            let descriptor = version.map(|version| ExternalPackage {
                identity: ExternalIdentity {
                    kind: ExternalKind::ExternalPackage,
                    source_set_id: manifest.source_set_id.clone(),
                    language: "javascript".into(),
                    package: key.clone(),
                    standard_library: false,
                },
                ecosystem: "npm",
                evidence: vec![ExternalEvidence::Manifest {
                    source_set_id: manifest.source_set_id.clone(),
                    native_revision_id: manifest.native_revision_id.clone(),
                    dependency_hash: manifest.dependency_hash.clone(),
                    path: manifest.path.clone(),
                    content_hash: manifest
                        .content_hash
                        .clone()
                        .expect("present manifest hash"),
                    import_root: key.clone(),
                    section: section.clone(),
                    key: key.clone(),
                    version_constraint: Some(version.into()),
                }],
            });
            match bindings.entry(key) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(descriptor);
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    match (entry.get_mut().as_mut(), descriptor) {
                        (Some(existing), Some(additional)) => {
                            existing.evidence.extend(additional.evidence);
                            existing.evidence.sort();
                            existing.evidence.dedup();
                        }
                        _ => {
                            *entry.get_mut() = None;
                        }
                    }
                }
            }
        }
    }
    Ok(Some(bindings))
}
fn npm_constraint(value: &str) -> bool {
    let value = value.strip_prefix(['^', '~']).unwrap_or(value);
    let mut parts = value.split('.');
    (0..3).all(|_| {
        parts.next().is_some_and(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (part.len() == 1 || !part.starts_with('0'))
        })
    }) && parts.next().is_none()
}
fn npm_root(specifier: &str) -> Option<&str> {
    let mut parts = specifier.split('/');
    let first = parts.next()?;
    let root_len = if first.starts_with('@') {
        first.len() + 1 + parts.next()?.len()
    } else {
        first.len()
    };
    if parts.any(|part| {
        part.is_empty()
            || matches!(part, "." | "..")
            || !part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
    }) {
        return None;
    }
    let root = &specifier[..root_len];
    valid_package("javascript", root, false).then_some(root)
}

/// What one extern prelude name of a crate root is proved to bind (#1265).
#[derive(Clone, Debug)]
pub enum RustBinding {
    /// A declared registry or git package.
    Package(ExternalPackage),
    /// The name is bound to two different identities across the member's tables.
    Conflict,
}

/// What one dependency entry of a member declares.
#[derive(Clone, Debug)]
enum Declared {
    Package(ExternalPackage),
    /// A path dependency: an in-repo crate, never an external package, by its directory.
    Local(String),
    /// A declaration this parser cannot prove.
    Unproved,
}

/// Every declaration of one binding name across a member's tables.
#[derive(Default)]
struct Bound {
    keys: std::collections::BTreeSet<String>,
    /// Each proved package, by identity, with its declarations' evidence merged.
    packages: BTreeMap<ExternalIdentity, ExternalPackage>,
    /// Each path dependency's directory.
    locals: std::collections::BTreeSet<String>,
    unproved: bool,
}
impl Bound {
    fn add(&mut self, key: &str, declared: Declared) {
        self.keys.insert(key.to_owned());
        match declared {
            Declared::Package(package) => {
                let merged = self
                    .packages
                    .entry(package.identity.clone())
                    .or_insert_with(|| ExternalPackage {
                        evidence: Vec::new(),
                        ..package.clone()
                    });
                merged.evidence.extend(package.evidence);
                merged.evidence.sort();
                merged.evidence.dedup();
            }
            Declared::Local(path) => {
                self.locals.insert(path);
            }
            Declared::Unproved => self.unproved = true,
        }
    }
    /// A conflict when two keys or two proved identities declare the name, whatever any
    /// unproved declaration says; otherwise the package, unless a declaration is unproved
    /// or a path dependency.
    fn binding(mut self) -> Option<RustBinding> {
        if self.keys.len() > 1 || self.packages.len() + self.locals.len() > 1 {
            return Some(RustBinding::Conflict);
        }
        if self.unproved {
            return None;
        }
        self.packages
            .pop_first()
            .map(|(_, package)| RustBinding::Package(package))
    }
}

/// The external packages each proved Cargo crate root binds, from its own member's
/// captured manifest (#1265). Path dependencies are in-repo crates, not packages.
#[derive(Clone, Debug, Default)]
pub struct RustPackages {
    /// Each crate root's bindings, by source set and root file: an index into `bindings`.
    roots: BTreeMap<(String, String), usize>,
    /// Each member's bindings, by extern prelude name: what it binds, or `None` when a
    /// declaration of it is unproved or a path dependency.
    bindings: Vec<BTreeMap<String, Option<RustBinding>>>,
    /// Each crate root's Cargo path dependencies (#1271): reach sites, not bindings.
    path_dependencies: super::cargo_workspace::PathDependencies,
}
impl RustPackages {
    /// These bindings with the crate roots' Cargo path dependencies (#1271).
    pub(super) fn with_path_dependencies(
        self,
        path_dependencies: super::cargo_workspace::PathDependencies,
    ) -> Self {
        Self {
            path_dependencies,
            ..self
        }
    }
    /// The Cargo path dependencies of the crate root `root_path`, in manifest order (#1271).
    pub(super) fn path_dependencies(
        &self,
        source_set_id: &str,
        root_path: &str,
    ) -> &[super::cargo_workspace::PathDependency] {
        self.path_dependencies
            .get(&(source_set_id.to_owned(), root_path.to_owned()))
            .map_or(&[], Vec::as_slice)
    }
    /// The bindings of every crate root the workspace model proves (#772): the root package
    /// and each workspace member, each from its own manifest.
    pub(super) fn new(
        manifests: &[ManifestInput],
        workspace: &super::cargo_workspace::Workspace,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let mut result = Self::default();
        let captured = Captured::new(manifests, work, check)?;
        for member in workspace.crate_manifests() {
            super::owner_step(work, check)?;
            let Some((manifest, root)) = captured.member(&member)? else {
                continue;
            };
            let mut bound: BTreeMap<String, Bound> = BTreeMap::new();
            for (section, dependencies) in super::cargo_workspace::dependency_tables(member.table) {
                for (key, value) in dependencies {
                    super::owner_step(work, check)?;
                    // Slice 2 selects these paths separately by effective extern name.
                    // Do not let them erase an independent package or manufacture a
                    // #1265 conflict merely because they reuse a manifest key.
                    if member.admitted_cross_path(&section, key) {
                        continue;
                    }
                    let name = key.replace('-', "_");
                    if !identifier(&name) {
                        continue;
                    }
                    let declared = declared(
                        manifest,
                        root,
                        &section,
                        key,
                        value,
                        member.dir,
                        member.root,
                        member.inherited,
                    );
                    bound.entry(name).or_default().add(key, declared);
                }
            }
            let index = result.bindings.len();
            result.bindings.push(
                bound
                    .into_iter()
                    .map(|(name, bound)| (name, bound.binding()))
                    .collect(),
            );
            for root in member.roots {
                result
                    .roots
                    .insert((member.source_set.to_owned(), root.to_owned()), index);
            }
        }
        Ok(result)
    }
    /// The bindings of `manifests`, with the workspace model built from them.
    #[cfg(test)]
    pub(super) fn from_manifests(
        manifests: &[ManifestInput],
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let workspace = super::cargo_workspace::Workspace::new(manifests, work, check)?;
        Self::new(manifests, &workspace, work, check)
    }
    /// Whether #1265 already decides this name (an explicit package or conflict).
    /// The implicit standard library fallback is not a manifest binding.
    pub(super) fn has_declared_binding(
        &self,
        source_set_id: &str,
        root_path: &str,
        name: &str,
    ) -> bool {
        self.roots
            .get(&(source_set_id.to_owned(), root_path.to_owned()))
            .and_then(|&index| self.bindings[index].get(name))
            .is_some_and(Option::is_some)
    }
    pub(super) fn is_implicit_stdlib(name: &str) -> bool {
        matches!(name, "std" | "core" | "alloc")
    }
    /// What `import_root` binds in the crate rooted at `root_path`. The Rust module resolver,
    /// not this manifest parser, proves the root; call only after applying the language's
    /// local binding precedence. A crate root no proved member owns binds only `std`, `core`
    /// and `alloc`, and so does a name the crate root's manifest does not declare.
    pub fn binding(
        &self,
        source_set_id: &str,
        root_path: &str,
        import_root: &str,
    ) -> Option<RustBinding> {
        if let Some(&index) = self
            .roots
            .get(&(source_set_id.to_owned(), root_path.to_owned()))
            && let Some(binding) = self.bindings[index].get(import_root)
        {
            return binding.clone();
        }
        if !Self::is_implicit_stdlib(import_root) {
            return None;
        }
        Some(RustBinding::Package(ExternalPackage {
            identity: ExternalIdentity {
                kind: ExternalKind::ExternalPackage,
                source_set_id: source_set_id.into(),
                language: "rust".into(),
                package: import_root.into(),
                standard_library: true,
            },
            ecosystem: "rust",
            evidence: vec![ExternalEvidence::StandardLibraryCatalog {
                catalog: "rust-standard-library:v1",
                entry: import_root.into(),
            }],
        }))
    }
    /// The package `import_root` binds in the crate rooted at `root_path`, as `binding`.
    #[cfg(test)]
    pub fn resolve(
        &self,
        source_set_id: &str,
        root_path: &str,
        import_root: &str,
    ) -> Option<ExternalPackage> {
        match self.binding(source_set_id, root_path, import_root)? {
            RustBinding::Package(package) => Some(package),
            RustBinding::Conflict => None,
        }
    }
}

/// The captured manifests by source set and path.
struct Captured<'m>(BTreeMap<(&'m str, &'m str), &'m ManifestInput>);
impl<'m> Captured<'m> {
    fn new(
        manifests: &'m [ManifestInput],
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let mut captured = BTreeMap::new();
        for manifest in manifests {
            super::owner_step(work, check)?;
            ensure!(
                captured
                    .insert(
                        (manifest.source_set_id.as_str(), manifest.path.as_str()),
                        manifest
                    )
                    .is_none(),
                "store_unavailable: duplicate architecture manifest"
            );
        }
        Ok(Self(captured))
    }

    /// The member's own manifest and its own workspace root's manifest, when captured.
    fn member(
        &self,
        member: &super::cargo_workspace::CrateManifest<'_>,
    ) -> Result<Option<(&'m ManifestInput, Option<&'m ManifestInput>)>> {
        let path = if member.dir.is_empty() {
            "Cargo.toml".to_owned()
        } else {
            format!("{}/Cargo.toml", member.dir)
        };
        let Some(&manifest) = self.0.get(&(member.source_set, path.as_str())) else {
            return Ok(None);
        };
        let root_path = if member.root.is_empty() {
            "Cargo.toml".to_owned()
        } else {
            format!("{}/Cargo.toml", member.root)
        };
        let root = self
            .0
            .get(&(member.source_set, root_path.as_str()))
            .copied();
        for input in std::iter::once(manifest).chain(root) {
            ensure!(
                input.bytes.is_some() == input.content_hash.is_some(),
                "store_unavailable: architecture manifest content"
            );
        }
        Ok(Some((manifest, root)))
    }
}

/// The registry and git packages one proved Cargo workspace member declares (#1269).
#[derive(Clone, Debug)]
pub(crate) struct RustMember {
    pub source_set_id: String,
    /// The member's package name.
    pub package: String,
    /// The member's directory, `""` for the root package (#1569, slice 3).
    pub dir: String,
    /// The crate root files it owns alone, its library root first.
    pub roots: Vec<String>,
    /// Each declaration, as the package and whether its table is a dev table (test role).
    /// A key in several tables is one declaration per table.
    pub declarations: Vec<(ExternalPackage, bool)>,
}

/// The Cargo dependency declarations of a snapshot's workspace members (#1269).
#[derive(Clone, Debug, Default)]
pub(crate) struct RustDeclarations {
    /// The package name of every proved member, with or without a crate root it owns.
    pub members: std::collections::BTreeSet<String>,
    /// The package name and directory of every proved member (#1569, slice 3).
    pub member_dirs: Vec<(String, String)>,
    /// The members that own a crate root alone, with their declarations.
    pub owners: Vec<RustMember>,
    /// The captured manifests a package or member needs that prove nothing, by source set and
    /// path: their declarations cannot be judged.
    pub unproved: Vec<(String, String)>,
    /// The nested workspace roots the comparisons of #1269 read (#1569).
    pub nested: super::cargo_workspace::NestedRoots,
}

/// The packages each proved member of the #772 workspace model declares (#1269), in its
/// normal, dev and build tables, either spelling, also under `[target.<cfg>]`. Inherited
/// entries resolve as [`RustPackages`] reads them. Path dependencies and declarations this
/// parser cannot prove are none; a root `[workspace.dependencies]` entry alone is none.
pub(crate) fn rust_declarations(
    manifests: &[ManifestInput],
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<RustDeclarations> {
    let workspace = super::cargo_workspace::Workspace::new(manifests, work, check)?;
    let captured = Captured::new(manifests, work, check)?;
    let mut result = RustDeclarations {
        members: workspace
            .member_packages()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        member_dirs: workspace
            .member_dirs()
            .map(|(package, dir)| (package.to_owned(), dir.to_owned()))
            .collect(),
        owners: Vec::new(),
        unproved: workspace.unproved().to_vec(),
        nested: workspace.nested_roots().clone(),
    };
    for member in workspace.crate_manifests() {
        super::owner_step(work, check)?;
        let Some((manifest, root)) = captured.member(&member)? else {
            continue;
        };
        let mut declarations = Vec::new();
        for (section, dependencies) in super::cargo_workspace::declaration_tables(member.table) {
            let test =
                section.ends_with("dev-dependencies") || section.ends_with("dev_dependencies");
            for (key, value) in dependencies {
                super::owner_step(work, check)?;
                if let Declared::Package(package) = declared(
                    manifest,
                    root,
                    &section,
                    key,
                    value,
                    member.dir,
                    member.root,
                    member.inherited,
                ) {
                    declarations.push((package, test));
                }
            }
        }
        let roots = member
            .library
            .into_iter()
            .chain(
                member
                    .roots
                    .iter()
                    .copied()
                    .filter(|root| Some(*root) != member.library),
            )
            .map(str::to_owned)
            .collect();
        result.owners.push(RustMember {
            source_set_id: member.source_set.to_owned(),
            package: member.package.to_owned(),
            dir: member.dir.to_owned(),
            roots,
            declarations,
        });
    }
    Ok(result)
}

/// What one dependency entry of a member declares. `workspace = true` takes the
/// `[workspace.dependencies]` entry of the same key from the member's own workspace root,
/// whose manifest is `root` and whose directory is `root_dir` (#1569), its `package`
/// included; a member-side `package` beside it is ignored, as Cargo ignores it. An inherited
/// `path` is read from `root_dir`.
#[allow(clippy::too_many_arguments)] // One entry's captured inputs stay explicit.
fn declared(
    manifest: &ManifestInput,
    root: Option<&ManifestInput>,
    section: &str,
    key: &str,
    value: &toml::Value,
    dir: &str,
    root_dir: &str,
    inherited: Option<&toml::Table>,
) -> Declared {
    let evidence =
        |input: &ManifestInput, section: &str, version: Option<&str>| ExternalEvidence::Manifest {
            source_set_id: input.source_set_id.clone(),
            native_revision_id: input.native_revision_id.clone(),
            dependency_hash: input.dependency_hash.clone(),
            path: input.path.clone(),
            content_hash: input.content_hash.clone().expect("present manifest hash"),
            import_root: key.replace('-', "_"),
            section: section.into(),
            key: key.into(),
            version_constraint: version.map(str::to_owned),
        };
    let inherits = match value {
        toml::Value::Table(declaration) => match declaration.get("workspace") {
            None => false,
            Some(toml::Value::Boolean(true)) => true,
            Some(_) => return Declared::Unproved,
        },
        _ => false,
    };
    let (source, evidence) = if inherits {
        let (Some(entry), Some(root)) = (inherited.and_then(|deps| deps.get(key)), root) else {
            return Declared::Unproved;
        };
        if entry.get("workspace").is_some() {
            return Declared::Unproved;
        }
        let source = source(entry, root_dir);
        let version = match source {
            Source::Package(_, version) => version,
            _ => None,
        };
        let mut evidence = vec![
            evidence(manifest, section, None),
            evidence(root, "workspace.dependencies", version),
        ];
        evidence.sort();
        (source, evidence)
    } else {
        let source = source(value, dir);
        let version = match source {
            Source::Package(_, version) => version,
            _ => None,
        };
        (source, vec![evidence(manifest, section, version)])
    };
    match source {
        Source::Package(package, _) => {
            let package = package.unwrap_or(key);
            if !valid_package("rust", package, false) {
                return Declared::Unproved;
            }
            Declared::Package(ExternalPackage {
                identity: ExternalIdentity {
                    kind: ExternalKind::ExternalPackage,
                    source_set_id: manifest.source_set_id.clone(),
                    language: "rust".into(),
                    package: package.into(),
                    standard_library: false,
                },
                ecosystem: "cargo",
                evidence,
            })
        }
        Source::Local(path) => Declared::Local(path),
        Source::Unproved => Declared::Unproved,
    }
}

/// Where one dependency declaration comes from.
enum Source<'a> {
    /// A registry or git package: its `package`, when renamed, and its version constraint.
    Package(Option<&'a str>, Option<&'a str>),
    /// A path dependency, by its directory joined to `dir`.
    Local(String),
    Unproved,
}

fn source<'a>(value: &'a toml::Value, dir: &str) -> Source<'a> {
    let declaration = match value {
        toml::Value::String(version) => return Source::Package(None, Some(version)),
        toml::Value::Table(declaration) => declaration,
        _ => return Source::Unproved,
    };
    if let Some(path) = declaration.get("path") {
        return match path
            .as_str()
            .and_then(|path| super::cargo_workspace::join(dir, path))
        {
            Some(path) => Source::Local(path),
            None => Source::Unproved,
        };
    }
    let text = |field: &str| match declaration.get(field) {
        None => Some(None),
        Some(value) => value.as_str().map(Some),
    };
    let (Some(package), Some(version), Some(git)) = (text("package"), text("version"), text("git"))
    else {
        return Source::Unproved;
    };
    if declaration.contains_key("workspace") || (version.is_none() && git.is_none()) {
        return Source::Unproved;
    }
    Source::Package(package, version)
}

#[cfg(test)]
mod python_catalog_tests {
    use super::*;

    #[test]
    fn python_catalog_roots_are_sorted_and_unique() {
        assert_eq!(PYTHON_STDLIB_ROOTS.len(), 300);
        assert!(PYTHON_STDLIB_ROOTS.windows(2).all(|pair| pair[0] < pair[1]));
        for root in PYTHON_STDLIB_ROOTS {
            assert!(python_standard_library("fixture", root).is_some());
        }
    }

    #[test]
    fn python_catalog_recognizes_pinned_cross_platform_roots() {
        for root in [
            "os", "email", "asyncio", "tomllib", "_winapi", "posix", "cProfile",
        ] {
            let package = python_standard_library("fixture", root).expect("pinned stdlib root");
            assert_eq!(package.identity.source_set_id, "fixture");
            assert_eq!(package.identity.language, "python");
            assert_eq!(package.identity.package, root);
            assert!(package.identity.standard_library);
            assert_eq!(package.ecosystem, "python");
            assert_eq!(
                package.evidence,
                vec![ExternalEvidence::StandardLibraryCatalog {
                    catalog: "python-standard-library:v2",
                    entry: root.into(),
                }]
            );
        }
        for root in [
            "email.mime",
            "jsonish",
            "OS",
            "requests",
            "test",
            "_testcapi",
        ] {
            assert!(python_standard_library("fixture", root).is_none());
        }
    }
}

#[cfg(test)]
mod javascript_package_tests {
    use super::*;

    fn packages(text: &str) -> JavascriptPackages {
        tree(&[("package.json", text)])
    }
    fn input(text: &str) -> ManifestInput {
        manifest_at("package.json", text)
    }
    fn manifest_at(path: &str, text: &str) -> ManifestInput {
        ManifestInput {
            source_set_id: "fixture".into(),
            native_revision_id: "revision".into(),
            dependency_hash: "dependencies".into(),
            path: path.into(),
            content_hash: Some("hash".into()),
            bytes: Some(text.as_bytes().to_vec()),
        }
    }
    /// The packages of captured manifests, with their #773 workspace members.
    fn tree(files: &[(&str, &str)]) -> JavascriptPackages {
        let manifests: Vec<_> = files
            .iter()
            .map(|(path, text)| manifest_at(path, text))
            .collect();
        let mut work = Work::new(super::super::work::reference_limit(0, 0));
        let workspaces =
            super::super::js_workspace::Workspaces::new(&manifests, &mut work, &mut || Ok(()))
                .unwrap();
        JavascriptPackages::new(&manifests, &workspaces, &mut work, &mut || Ok(())).unwrap()
    }
    fn label(specifier: &str) -> Option<String> {
        node_standard_library("fixture", specifier, "javascript").map(|package| {
            let [ExternalEvidence::StandardLibraryCatalog { catalog, entry }] =
                &package.evidence[..]
            else {
                panic!("one catalog evidence");
            };
            assert_eq!(*catalog, "node-standard-library:v2");
            assert_eq!(*entry, package.identity.package);
            assert!(package.identity.standard_library);
            assert_eq!(package.ecosystem, "node");
            assert!(valid_package("javascript", entry, true), "{entry}");
            entry.clone()
        })
    }
    #[test]
    fn node_labels_cover_every_pinned_builtin_in_both_spellings() {
        assert_eq!(NODE_BUILTIN_IDS.len(), 72);
        assert!(
            NODE_BUILTIN_IDS
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0)
        );
        let roots: std::collections::BTreeSet<_> = NODE_BUILTIN_IDS
            .iter()
            .map(|(id, _)| id.split('/').next().unwrap())
            .collect();
        assert_eq!(roots.len(), 59);
        let bare: std::collections::BTreeSet<_> =
            roots.iter().filter(|root| node_bare_root(root)).collect();
        assert_eq!(bare.len(), 56);
        for (id, scheme_only) in NODE_BUILTIN_IDS {
            let root = id.split('/').next().unwrap();
            assert_eq!(
                label(&format!("node:{id}")).as_deref(),
                Some(root),
                "node:{id}"
            );
            assert_eq!(label(id).as_deref(), (!scheme_only).then_some(root), "{id}");
        }
        for (specifier, root) in [
            ("crypto", "crypto"),
            ("node:crypto", "crypto"),
            ("child_process", "child_process"),
            ("node:child_process", "child_process"),
            ("path/posix", "path"),
            ("node:path/win32", "path"),
            ("util/types", "util"),
            ("node:stream/web", "stream"),
            ("_http_agent", "_http_agent"),
            ("node:test", "test"),
            ("node:test/reporters", "test"),
            ("node:sqlite", "sqlite"),
            ("node:sea", "sea"),
        ] {
            assert_eq!(label(specifier).as_deref(), Some(root), "{specifier}");
        }
        for specifier in [
            "test",
            "test/reporters",
            "sqlite",
            "sea",
            "node:unknown",
            "node:node:fs",
            "node:fs/fake",
            "http/fake",
            "node:",
            "node:internal/util",
            "internal/util",
            "node:eslint.config_partial",
            "NODE:fs",
            "./fs.js",
            "../path.js",
        ] {
            assert_eq!(label(specifier), None, "{specifier}");
        }
        assert!(valid_package("typescript", "_http_agent", true));
        assert!(!valid_package("typescript", "__http_agent", true));
        assert!(!valid_package("typescript", "._http", true));
        assert!(!valid_package("typescript", "_http_agent", false));
    }
    #[test]
    fn node_labels_precede_npm_and_bare_roots_block_npm_inference() {
        let dependencies: BTreeMap<_, _> = NODE_BUILTIN_IDS
            .iter()
            .map(|(id, _)| (id.split('/').next().unwrap(), "1.2.3"))
            .collect();
        let packages = packages(&serde_json::json!({"dependencies":dependencies}).to_string());
        for (id, scheme_only) in NODE_BUILTIN_IDS {
            let root = id.split('/').next().unwrap();
            let resolved = packages.resolve("fixture", "app.js", id, "javascript");
            if *scheme_only {
                // Bare `test`, `sqlite` and `sea` name npm packages, not builtins.
                let package = resolved.unwrap();
                assert_eq!(package.ecosystem, "npm", "{id}");
                assert_eq!(package.identity.package, root);
            } else {
                assert_eq!(resolved.unwrap().ecosystem, "node", "{id}");
            }
            if !scheme_only {
                assert!(
                    packages
                        .resolve("fixture", "app.js", &format!("{root}/fake"), "javascript")
                        .is_none(),
                    "{root}/fake"
                );
            }
        }
        for specifier in ["node:unknown", "node:test/fake", "node:sqlite/x"] {
            assert!(
                packages
                    .resolve("fixture", "app.js", specifier, "javascript")
                    .is_none()
            );
        }
    }
    #[test]
    fn bare_specifiers_resolve_against_the_nearest_captured_package_json() {
        let packages = tree(&[
            (
                "package.json",
                r#"{"name":"root","dependencies":{"root-only":"1.0.0","shared":"1.0.0"}}"#,
            ),
            (
                "tools/build/package.json",
                r#"{"dependencies":{"esbuild":"^0.20.2","shared":"2.0.0","test":"1.0.0"}}"#,
            ),
            ("tools/broken/package.json", "{ invalid"),
            (
                "tools/node_modules/pkg/package.json",
                r#"{"dependencies":{"esbuild":"1.0.0"}}"#,
            ),
        ]);
        let manifest = |path: &str, specifier: &str| {
            packages
                .resolve("fixture", path, specifier, "javascript")
                .map(|package| {
                    assert_eq!(package.ecosystem, "npm");
                    let paths: Vec<_> = package
                        .evidence
                        .iter()
                        .map(|evidence| match evidence {
                            ExternalEvidence::Manifest {
                                path,
                                version_constraint,
                                ..
                            } => format!("{path}@{}", version_constraint.as_deref().unwrap()),
                            other => panic!("{other:?}"),
                        })
                        .collect();
                    paths.join(",")
                })
        };
        for importer in ["tools/build/build.mjs", "tools/build/lib/deep/x.js"] {
            assert_eq!(
                manifest(importer, "esbuild").as_deref(),
                Some("tools/build/package.json@^0.20.2")
            );
            assert_eq!(
                manifest(importer, "shared").as_deref(),
                Some("tools/build/package.json@2.0.0")
            );
            // The nearest manifest decides alone: no fallback to the root's declarations.
            assert_eq!(manifest(importer, "root-only"), None);
            assert_eq!(
                manifest(importer, "test").as_deref(),
                Some("tools/build/package.json@1.0.0")
            );
            assert_eq!(manifest(importer, "unknown-package"), None);
        }
        for importer in ["app.js", "tools/other/x.js", "tools/x.js"] {
            assert_eq!(
                manifest(importer, "shared").as_deref(),
                Some("package.json@1.0.0")
            );
            assert_eq!(manifest(importer, "esbuild"), None);
        }
        // A malformed nearest manifest proves nothing, and never defers to the root.
        assert_eq!(manifest("tools/broken/x.js", "root-only"), None);
        assert_eq!(manifest("tools/broken/x.js", "shared"), None);
        // node_modules supplies and receives no npm labels; builtins still label.
        for importer in [
            "tools/node_modules/pkg/index.js",
            "tools/node_modules/pkg/lib/x.js",
        ] {
            assert_eq!(manifest(importer, "esbuild"), None);
            assert_eq!(manifest(importer, "shared"), None);
            assert!(
                packages
                    .resolve("fixture", importer, "node:fs", "javascript")
                    .is_some()
            );
        }
        assert!(
            packages
                .resolve("other", "app.js", "shared", "javascript")
                .is_none()
        );
        assert!(
            packages.resolution_work("fixture", "tools/build/deep/x.js", "absent", "javascript")
                > packages.resolution_work("fixture", "x.js", "absent", "javascript")
        );
    }
    #[test]
    fn workspace_roots_and_members_keep_supplying_no_npm_labels() {
        const DEP: &str = r#""dependencies":{"widget":"1.0.0"}"#;
        let root = format!(r#"{{"name":"acme","workspaces":["packages/*"],{DEP}}}"#);
        let ui = format!(r#"{{"name":"@acme/ui",{DEP}}}"#);
        let unnamed = format!("{{{DEP}}}");
        let tool = format!("{{{DEP}}}");
        let widget = |packages: &JavascriptPackages, path: &str| {
            packages
                .resolve("fixture", path, "widget", "javascript")
                .is_some()
        };
        let npm = tree(&[
            ("package.json", &root),
            ("packages/ui/package.json", &ui),
            ("packages/unnamed/package.json", &unnamed),
            ("tools/package.json", &tool),
        ]);
        assert!(!widget(&npm, "index.js"));
        assert!(!widget(&npm, "packages/ui/src/index.js"));
        assert!(!widget(&npm, "packages/unnamed/index.js"));
        // A nested package outside the members is not a member.
        assert!(widget(&npm, "tools/x.js"));
        let unreadable = tree(&[
            ("package.json", &format!(r#"{{"workspaces":42,{DEP}}}"#)),
            ("tools/package.json", &tool),
        ]);
        assert!(!widget(&unreadable, "index.js"));
        assert!(!widget(&unreadable, "tools/x.js"));
        let pnpm = tree(&[
            ("package.json", &unnamed),
            ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
            ("packages/ui/package.json", &ui),
            ("tools/package.json", &tool),
        ]);
        assert!(widget(&pnpm, "index.js"));
        assert!(!widget(&pnpm, "packages/ui/src/index.js"));
        assert!(widget(&pnpm, "tools/x.js"));
    }
    #[test]
    fn captured_bindings_merge_sections_but_never_infer_installation_or_members() {
        let packages = packages(
            r#"{"dependencies":{"widget":"^1.2.3","@scope/tool":"2.3.4","test":"1.0.0","sea":"1.0.0"},"devDependencies":{"widget":"~2.3.4"},"optionalDependencies":{"widget":"3.4.5"},"peerDependencies":{"widget":"4.5.6"}}"#,
        );
        assert!(packages.resolution_work("fixture", "app.js", "widget/sub/path", "javascript") > 4);
        assert_eq!(
            packages.resolution_work("fixture", "app.js", "absent", "javascript"),
            1 + "app.js".len()
        );
        assert!(packages.resolution_work("fixture", "app.js", "node:fs", "javascript") > 1);
        let widget = packages
            .resolve("fixture", "app.js", "widget/sub/path", "javascript")
            .unwrap();
        assert_eq!(widget.identity.package, "widget");
        assert!(!widget.identity.standard_library);
        assert_eq!(widget.ecosystem, "npm");
        assert_eq!(widget.evidence.len(), 4);
        for evidence in widget.evidence {
            let ExternalEvidence::Manifest {
                import_root,
                key,
                version_constraint,
                ..
            } = evidence
            else {
                panic!("manifest evidence");
            };
            assert_eq!(import_root, "widget");
            assert_eq!(key, "widget");
            assert!(version_constraint.is_some());
        }
        for specifier in ["@scope/tool", "@scope/tool/sub", "test/reporters", "sea"] {
            assert!(
                packages
                    .resolve("fixture", "app.js", specifier, "javascript")
                    .is_some()
            );
        }
        for specifier in [
            "absent",
            "widget/",
            "widget//x",
            "widget/../x",
            "widget/x?query",
            "widget/x#hash",
            "widget/x\\y",
            "@scope",
            "@scope//x",
            "https://widget",
            "#widget",
        ] {
            assert!(
                packages
                    .resolve("fixture", "app.js", specifier, "javascript")
                    .is_none()
            );
        }
        assert!(
            packages
                .resolve("other-source-set", "app.js", "widget", "javascript")
                .is_none()
        );
    }
    #[test]
    fn identities_carry_the_importing_language() {
        let packages = packages(r#"{"dependencies":{"lodash":"^4.17.21"}}"#);
        for language in ["javascript", "typescript"] {
            for specifier in ["lodash/fp", "fs"] {
                let package = packages
                    .resolve("fixture", "app.js", specifier, language)
                    .unwrap();
                assert_eq!(package.identity.language, language);
            }
        }
        assert!(
            packages.resolution_work("fixture", "app.js", "lodash", "typescript")
                > packages.resolution_work("fixture", "app.js", "lodash", "ts")
        );
        assert!(valid_package("typescript", "fs", true));
        assert!(!valid_package("typescript", "@scope/fs", true));
        assert!(valid_package("typescript", "@scope/tool", false));
        assert!(valid_package("typescript", "lodash", false));
    }
    #[test]
    fn unsupported_competitors_duplicates_and_contexts_never_last_win() {
        for constraint in [
            "npm:other@1.2.3",
            "workspace:*",
            "file:../x",
            "latest",
            "*",
            ">=1.2.3",
            "1.2",
            "1.2.3-beta",
            "1.2.3+build",
            " 1.2.3",
            "01.2.3",
        ] {
            let text = serde_json::json!({"dependencies":{"widget":"1.2.3"}, "peerDependencies":{"widget":constraint}}).to_string();
            assert!(
                packages(&text)
                    .resolve("fixture", "app.js", "widget", "javascript")
                    .is_none(),
                "{constraint}"
            );
        }
        for text in [
            r#"{"dependencies":{"widget":"1.2.3","widget":"2.3.4"}}"#,
            r#"{"dependencies":{"widget":"1.2.3"},"dependencies":{"widget":"2.3.4"}}"#,
            r#"{"dependencies":{"widget":"1.2.3"},"devDependencies":{"widget":42}}"#,
            r#"{"name":"widget","dependencies":{"widget":"1.2.3"}}"#,
            r#"{"workspaces":["packages/*"],"dependencies":{"widget":"1.2.3"}}"#,
            r#"{"dependencies":{"widget":"1.2.3"},"peerDependencies":[]}"#,
            "invalid json",
        ] {
            assert!(
                packages(text)
                    .resolve("fixture", "app.js", "widget", "javascript")
                    .is_none(),
                "{text}"
            );
        }
    }
    #[test]
    fn parsing_shares_work_budget_and_checks_cancellation() {
        let input = input(r#"{"dependencies":{"widget":"1.2.3"}}"#);
        let mut work = Work::new(0);
        let none = super::super::js_workspace::Workspaces::default();
        let error =
            JavascriptPackages::new(std::slice::from_ref(&input), &none, &mut work, &mut || {
                Ok(())
            })
            .err()
            .unwrap();
        assert!(error.to_string().starts_with("bounded_work:"));
        let mut visits = 0;
        let error = JavascriptPackages::new(
            &[input],
            &none,
            &mut Work::new(super::super::work::reference_limit(0, 0)),
            &mut || {
                visits += 1;
                if visits >= 2 {
                    anyhow::bail!("cancelled");
                }
                Ok(())
            },
        )
        .err()
        .unwrap();
        assert_eq!(error.to_string(), "cancelled");
    }
}

#[cfg(test)]
mod rust_package_tests {
    use super::*;

    const SET: &str = "source-set:test";
    const MANIFEST: &str = r#"[package]
name = "fixture"
version = "0.1.0"
edition = "2021"
[dependencies]
wire = { package = "upstream-wire", version = "^2" }
local = { path = "vendor/local", version = "1" }
[dev-dependencies]
test_wire = { package = "upstream-wire", version = "^3" }
"#;

    fn manifest_at(path: &str, text: &str) -> ManifestInput {
        ManifestInput {
            source_set_id: SET.into(),
            native_revision_id: "revision:test".into(),
            dependency_hash: "dependency-hash".into(),
            path: path.into(),
            content_hash: Some(format!("content-hash:{path}")),
            bytes: Some(text.as_bytes().to_vec()),
        }
    }
    fn manifest(text: &str) -> ManifestInput {
        manifest_at("Cargo.toml", text)
    }
    fn packages(manifests: &[ManifestInput]) -> RustPackages {
        let bytes = manifests
            .iter()
            .map(|m| m.bytes.as_ref().map_or(0, Vec::len))
            .sum();
        let limit = crate::references::work::reference_limit(1, bytes);
        RustPackages::from_manifests(manifests, &mut Work::new(limit), &mut || Ok(())).unwrap()
    }
    fn package(packages: &RustPackages, root: &str, name: &str) -> Option<String> {
        packages
            .resolve(SET, root, name)
            .map(|package| package.identity.package)
    }

    #[test]
    fn normalized_import_collisions_and_unproved_ownership_never_guess_packages() {
        let packages = packages(&[manifest(
            "[package]
name='fixture'
version='1.0.0'
[dependencies]
wire-core='1'
wire_core='1'
plain={package='literal-upstream',version='2'}
local={path='vendor/local',version='1'}
[target.'cfg(unix)'.dependencies]
target_wire={package='target-upstream',version='4'}",
        )]);
        assert!(packages.resolve(SET, "src/lib.rs", "wire_core").is_none());
        assert!(matches!(
            packages.binding(SET, "src/lib.rs", "wire_core"),
            Some(RustBinding::Conflict)
        ));
        // A file no proved member owns as a crate root binds no declared package.
        assert!(packages.resolve(SET, "src/other.rs", "plain").is_none());
        assert!(packages.resolve(SET, "src/lib.rs", "local").is_none());
        for (root, name) in [
            ("plain", "literal-upstream"),
            ("target_wire", "target-upstream"),
        ] {
            let package = packages.resolve(SET, "src/lib.rs", root).unwrap();
            assert_eq!(package.identity.package, name);
            assert!(!package.identity.standard_library);
        }
        let limit = crate::references::work::reference_limit(1, MANIFEST.len());
        let error =
            RustPackages::from_manifests(&[manifest(MANIFEST)], &mut Work::new(limit), &mut || {
                anyhow::bail!("cancelled")
            })
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "cancelled");
    }

    #[test]
    fn repeated_identical_binding_merges_evidence_and_cargo_roots_are_checked_separately() {
        let packages = packages(&[manifest(
            "[package]\nname='fixture'\nversion='1.0.0'\nautobins=false\n[dependencies]\nwire={package='upstream-wire',version='1'}\n[dev-dependencies]\nwire={package='upstream-wire',version='2'}\n[target.'cfg(unix)'.dependencies]\nwire={package='upstream-wire',version='3'}",
        )]);
        assert!(packages.resolve(SET, "src/main.rs", "wire").is_none());
        let package = packages.resolve(SET, "src/lib.rs", "wire").unwrap();
        assert_eq!(package.evidence.len(), 3);
        assert_eq!(package.identity.package, "upstream-wire");
        let packages = self::packages(&[manifest(
            "[package]\nname='fixture'\nversion='1.0.0'\n[dependencies]\nwire={package='one',version='1'}\n[dev-dependencies]\nwire={package='two',version='1'}",
        )]);
        assert!(matches!(
            packages.binding(SET, "src/lib.rs", "wire"),
            Some(RustBinding::Conflict)
        ));
    }

    /// Normal and dev tables bind in lib and bin sources, each also under a target table
    /// and in the legacy underscore spelling; build tables bind nothing there (#1265).
    #[test]
    fn normal_and_dev_tables_bind_and_build_tables_do_not() {
        let packages = packages(&[manifest(
            "[package]\nname='fixture'\nversion='1.0.0'\n\
             [dependencies]\nnormal='1'\n\
             [dev-dependencies]\ndev='1'\n\
             [dev_dependencies]\nlegacy_dev='1'\n\
             [build-dependencies]\nbuild='1'\n\
             [build_dependencies]\nlegacy_build='1'\n\
             [target.'cfg(unix)'.dev-dependencies]\ntarget_dev='1'\n\
             [target.'cfg(unix)'.dev_dependencies]\ntarget_legacy_dev='1'\n\
             [target.'cfg(unix)'.build-dependencies]\ntarget_build='1'\n\
             [target.'cfg(unix)'.build_dependencies]\ntarget_legacy_build='1'\n",
        )]);
        for root in ["src/lib.rs", "src/main.rs"] {
            for name in [
                "normal",
                "dev",
                "legacy_dev",
                "target_dev",
                "target_legacy_dev",
            ] {
                assert_eq!(package(&packages, root, name).as_deref(), Some(name));
            }
            for name in [
                "build",
                "legacy_build",
                "target_build",
                "target_legacy_build",
            ] {
                assert!(packages.binding(SET, root, name).is_none(), "{name}");
            }
        }
        let evidence = &packages
            .resolve(SET, "src/lib.rs", "target_legacy_dev")
            .unwrap()
            .evidence;
        assert!(matches!(
            &evidence[..],
            [ExternalEvidence::Manifest { section, .. }]
                if section == "target.cfg(unix).dev_dependencies"
        ));
        // A build dependency that shares a normal dependency's key adds no conflict.
        let packages = self::packages(&[manifest(
            "[package]\nname='fixture'\nversion='1.0.0'\n[dependencies]\nwire='1'\n[build-dependencies]\nwire={package='other',version='1'}",
        )]);
        assert_eq!(
            package(&packages, "src/lib.rs", "wire").as_deref(),
            Some("wire")
        );
    }

    const WORKSPACE: &str = "[workspace]\nmembers = ['crates/*']\n\
        [workspace.dependencies]\n\
        tauri-plugin-shell = '2'\n\
        js = { package = 'rquickjs', version = '0.6' }\n\
        local = { path = 'crates/local' }\n\
        nested = { workspace = true, version = '1' }\n";

    /// Each member's own manifest binds its crate roots, and `workspace = true` inherits the
    /// root's `[workspace.dependencies]` entry, its `package` included (#1265).
    #[test]
    fn members_bind_their_own_and_inherited_dependencies() {
        let packages = packages(&[
            manifest(WORKSPACE),
            manifest_at(
                "crates/app/Cargo.toml",
                "[package]\nname='app'\nversion='1.0.0'\n\
                 [dependencies]\naxum='0.7'\n\
                 tauri-plugin-shell={ workspace = true, features = ['x'] }\n\
                 js={ workspace = true, package = 'plain' }\n\
                 local={ workspace = true }\n\
                 nested={ workspace = true }\n\
                 missing={ workspace = true }\n\
                 off={ workspace = false, version = '1' }\n\
                 quick={ package = 'rquickjs', version = '0.6' }\n",
            ),
            manifest_at(
                "crates/other/Cargo.toml",
                "[package]\nname='other'\nversion='1.0.0'\n[dependencies]\nserde='1'\n",
            ),
            // Not a member: the root's `members` does not match it.
            manifest_at(
                "tools/x/Cargo.toml",
                "[package]\nname='x'\nversion='1.0.0'\n[dependencies]\nregex='1'\n",
            ),
        ]);
        for root in ["crates/app/src/lib.rs", "crates/app/src/main.rs"] {
            assert_eq!(package(&packages, root, "axum").as_deref(), Some("axum"));
            assert_eq!(
                package(&packages, root, "tauri_plugin_shell").as_deref(),
                Some("tauri-plugin-shell")
            );
            assert_eq!(package(&packages, root, "js").as_deref(), Some("rquickjs"));
            assert_eq!(
                package(&packages, root, "quick").as_deref(),
                Some("rquickjs")
            );
            // `off` says `workspace = false`, which Cargo rejects, and the root's `nested`
            // entry itself says `workspace`: neither proves a package, version or not.
            for unproved in ["local", "nested", "missing", "off", "serde"] {
                assert!(
                    packages.binding(SET, root, unproved).is_none(),
                    "{unproved}"
                );
            }
        }
        let inherited = packages
            .resolve(SET, "crates/app/src/lib.rs", "js")
            .unwrap();
        let evidence: Vec<_> = inherited
            .evidence
            .iter()
            .map(|e| match e {
                ExternalEvidence::Manifest {
                    path,
                    section,
                    key,
                    version_constraint,
                    ..
                } => (
                    path.as_str(),
                    section.as_str(),
                    key.as_str(),
                    version_constraint.as_deref(),
                ),
                ExternalEvidence::StandardLibraryCatalog { .. } => unreachable!(),
            })
            .collect();
        assert_eq!(
            evidence,
            [
                ("Cargo.toml", "workspace.dependencies", "js", Some("0.6")),
                ("crates/app/Cargo.toml", "dependencies", "js", None),
            ]
        );
        assert_eq!(
            package(&packages, "crates/other/src/lib.rs", "serde").as_deref(),
            Some("serde")
        );
        assert!(
            packages
                .binding(SET, "crates/other/src/lib.rs", "axum")
                .is_none()
        );
        // A virtual root has no crate of its own, and a non-member binds nothing.
        assert!(packages.binding(SET, "src/lib.rs", "axum").is_none());
        assert!(
            packages
                .binding(SET, "tools/x/src/lib.rs", "regex")
                .is_none()
        );
        assert_eq!(
            package(&packages, "crates/app/src/lib.rs", "std").as_deref(),
            Some("std")
        );
    }

    /// One key bound to different identities across a member's tables is a conflict; a path
    /// dependency is an identity of its own, never an external package (#1265).
    #[test]
    fn a_key_bound_to_two_identities_is_a_conflict() {
        let member = |deps: &str| {
            packages(&[
                manifest(WORKSPACE),
                manifest_at(
                    "crates/app/Cargo.toml",
                    &format!("[package]\nname='app'\nversion='1.0.0'\n{deps}"),
                ),
            ])
            .binding(SET, "crates/app/src/lib.rs", "wire")
        };
        for conflict in [
            "[dependencies]\nwire='1'\n[target.'cfg(unix)'.dependencies]\nwire={package='other',version='1'}",
            "[dependencies]\nwire='1'\n[dev-dependencies]\nwire={path='../wire'}",
            "[dependencies]\nwire={path='../a'}\n[dev_dependencies]\nwire={path='../b'}",
            // Two proved identities conflict wherever an unproved declaration sits.
            "[dependencies]\nwire={version=1}\n[dev-dependencies]\nwire='1'\n[target.'cfg(unix)'.dependencies]\nwire={package='other',version='1'}",
            "[dependencies]\nwire='1'\n[dev-dependencies]\nwire={version=1}\n[target.'cfg(unix)'.dependencies]\nwire={package='other',version='1'}",
            "[dependencies]\nwire='1'\n[dev-dependencies]\nwire={package='other',version='1'}\n[target.'cfg(unix)'.dependencies]\nwire={version=1}",
        ] {
            assert!(
                matches!(member(conflict), Some(RustBinding::Conflict)),
                "{conflict}"
            );
        }
        for unknown in [
            "[dependencies]\nwire={path='../a'}\n[dev-dependencies]\nwire={path='../a/'}",
            "[dependencies]\nwire='1'\n[dev-dependencies]\nwire={version=1}",
        ] {
            assert!(member(unknown).is_none(), "{unknown}");
        }
        assert!(matches!(
            member("[dependencies]\nwire='1'\n[target.'cfg(unix)'.dependencies]\nwire='2'"),
            Some(RustBinding::Package(package)) if package.evidence.len() == 2
        ));
    }

    /// Cargo builds `src/main.rs` beside an explicit `[[bin]]` list unless discovery is off or
    /// a `[[bin]]` takes the package's name for another file (#1190).
    #[test]
    fn src_main_keeps_attribution_beside_an_explicit_bin_list() {
        let main_allowed = |targets: &str| {
            let packages = packages(&[manifest(&format!(
                "[package]\nname='fixture'\nversion='1.0.0'\n{targets}\n[dependencies]\nwire={{package='upstream-wire',version='1'}}"
            ))]);
            assert!(
                packages.resolve(SET, "src/lib.rs", "wire").is_some(),
                "{targets}"
            );
            packages.resolve(SET, "src/main.rs", "wire").is_some()
        };
        let stub = "[[bin]]\nname='stub'\npath='src/bin/stub.rs'";
        for allowed in [
            format!("edition='2024'\n{stub}"),
            format!("autobins=true\n{stub}"),
            format!("edition.workspace=true\n{stub}\n[workspace.package]\nedition='2021'"),
            // A `[[bin]]` naming `src/main.rs` by path or by the package's name.
            format!("edition='2015'\n{stub}\n[[bin]]\nname='fixture'\npath='./src/main.rs'"),
            format!("{stub}\n[[bin]]\nname='fixture'"),
        ] {
            assert!(main_allowed(&allowed), "{allowed}");
        }
        for refused in [
            format!("edition='2024'\nautobins=false\n{stub}"),
            // Edition 2015 turns discovery off once any `[[bin]]` is listed.
            stub.to_owned(),
            format!("edition='2015'\n{stub}"),
            format!("edition.workspace=true\n{stub}\n[workspace.package]\nedition='2015'"),
            format!("edition=2021\n{stub}"),
            // A `[[bin]]` with the package's name and another path replaces it.
            "edition='2021'\n[[bin]]\nname='fixture'\npath='src/bin/other.rs'".to_owned(),
        ] {
            assert!(!main_allowed(&refused), "{refused}");
        }
    }
}
