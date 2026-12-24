//! Trellis usage skills served through the MCP skills extension (#1437).
//!
//! The skill files under `skills/` are compiled into the binary, so a skill always matches
//! the tools of the server that serves it, and every manifest digest and size is computed
//! from the exact bytes `resources/read` serves. Only a modern (2026-07-28) connection
//! sees the extension; legacy connections keep their method set.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const EXTENSION: &str = "io.modelcontextprotocol/skills";

/// The `propose-rules` skill's reference files, which the proposal prompt also carries
/// (`architecture::prompt_result`), so clients without skills keep the same guidance.
pub const RULES_GRAMMAR: &str =
    include_str!("../../skills/propose-rules/references/rules-grammar.md");
pub const RULES_APPS: &str = include_str!("../../skills/propose-rules/references/apps.md");
pub const RULES_PER_APP: &str =
    include_str!("../../skills/propose-rules/references/per-app-layers.md");

struct Skill {
    name: &'static str,
    /// `(path, text)`, `SKILL.md` first.
    files: &'static [(&'static str, &'static str)],
}

static SKILLS: [Skill; 4] = [
    Skill {
        name: "explore-checkout",
        files: &[(
            "SKILL.md",
            include_str!("../../skills/explore-checkout/SKILL.md"),
        )],
    },
    Skill {
        name: "impact-analysis",
        files: &[(
            "SKILL.md",
            include_str!("../../skills/impact-analysis/SKILL.md"),
        )],
    },
    Skill {
        name: "evidence-freshness",
        files: &[(
            "SKILL.md",
            include_str!("../../skills/evidence-freshness/SKILL.md"),
        )],
    },
    Skill {
        name: "propose-rules",
        files: &[
            (
                "SKILL.md",
                include_str!("../../skills/propose-rules/SKILL.md"),
            ),
            ("references/rules-grammar.md", RULES_GRAMMAR),
            ("references/apps.md", RULES_APPS),
            ("references/per-app-layers.md", RULES_PER_APP),
        ],
    },
];

/// One admitted skills-extension request. URIs are resolved at admission, so an unknown
/// one is a protocol error (`-32602`) and answering cannot fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    List,
    /// Explore has no skills, including direct URI access.
    ListEmpty,
    /// A skill, by its index.
    Get(usize),
    /// A skill file, by skill and file index.
    Read(usize, usize),
    /// `resources/list`: skill files are reached through `skills/list`, so it is empty.
    ListResources,
    ListTemplates,
}

/// The skill list a session of `tools` gets.
pub fn list_for(tools: super::catalog::ToolSet) -> Method {
    if tools.explore_text() {
        Method::ListEmpty
    } else {
        Method::List
    }
}

fn uri(skill: &Skill, path: &str) -> String {
    format!("skill://{}/{path}", skill.name)
}

/// The skill whose `SKILL.md` has this URI.
pub fn skill(uri: &str) -> Option<usize> {
    let name = uri.strip_prefix("skill://")?.strip_suffix("/SKILL.md")?;
    SKILLS.iter().position(|skill| skill.name == name)
}

/// The skill file with this URI.
pub fn file(uri: &str) -> Option<(usize, usize)> {
    let rest = uri.strip_prefix("skill://")?;
    SKILLS.iter().enumerate().find_map(|(index, skill)| {
        let path = rest.strip_prefix(skill.name)?.strip_prefix('/')?;
        let file = skill.files.iter().position(|(name, _)| *name == path)?;
        Some((index, file))
    })
}

/// The YAML frontmatter as a JSON object. The files are ours and use one plain
/// `key: value` line per field; the tests hold every file to that subset.
fn frontmatter(text: &str) -> Value {
    let block = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map(|(block, _)| block)
        .expect("SKILL.md starts with frontmatter");
    let fields = block
        .lines()
        .map(|line| {
            let (key, value) = line.split_once(": ").expect("frontmatter field");
            (key.to_owned(), json!(value))
        })
        .collect::<serde_json::Map<_, _>>();
    Value::Object(fields)
}

fn entry(skill: &Skill) -> Value {
    let resources: Vec<Value> = skill
        .files
        .iter()
        .map(|(path, text)| {
            json!({"uri":uri(skill, path),
                "digest":format!("sha256:{}", hex::encode(Sha256::digest(text.as_bytes()))),
                "size":text.len()})
        })
        .collect();
    json!({"uri":uri(skill, "SKILL.md"),"frontmatter":frontmatter(skill.files[0].1),
        "resources":resources})
}

/// The result of an admitted request. Results carry the same caching hints as every
/// other modern result.
pub fn answer(method: Method) -> Value {
    let mut result = match method {
        Method::List => json!({"skills":SKILLS.iter().map(entry).collect::<Vec<_>>()}),
        Method::ListEmpty => json!({"skills":[]}),
        Method::Get(index) => json!({"skill":entry(&SKILLS[index])}),
        Method::Read(index, file) => {
            let skill = &SKILLS[index];
            let (path, text) = skill.files[file];
            json!({"contents":[{"uri":uri(skill, path),"mimeType":"text/markdown","text":text}]})
        }
        Method::ListResources => json!({"resources":[]}),
        Method::ListTemplates => json!({"resourceTemplates":[]}),
    };
    result["resultType"] = json!("complete");
    result["ttlMs"] = json!(0);
    result["cacheScope"] = json!("private");
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_text(uri: &str) -> String {
        let (skill, file) = super::file(uri).unwrap_or_else(|| panic!("unknown {uri}"));
        let result = answer(Method::Read(skill, file));
        assert_eq!(result["contents"].as_array().unwrap().len(), 1);
        assert_eq!(result["contents"][0]["uri"], uri);
        result["contents"][0]["text"].as_str().unwrap().to_owned()
    }

    #[test]
    fn list_and_get_have_the_extension_shapes() {
        let list = answer(Method::List);
        let names: Vec<_> = list["skills"]
            .as_array()
            .unwrap()
            .iter()
            .map(|skill| skill["frontmatter"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "explore-checkout",
                "impact-analysis",
                "evidence-freshness",
                "propose-rules"
            ]
        );
        let mut keys: Vec<_> = list.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["cacheScope", "resultType", "skills", "ttlMs"]);
        assert_eq!(
            (&list["resultType"], &list["ttlMs"], &list["cacheScope"]),
            (&json!("complete"), &json!(0), &json!("private"))
        );
        for (index, entry) in list["skills"].as_array().unwrap().iter().enumerate() {
            let name = entry["frontmatter"]["name"].as_str().unwrap();
            assert_eq!(entry["uri"], format!("skill://{name}/SKILL.md"));
            let mut keys: Vec<_> = entry.as_object().unwrap().keys().cloned().collect();
            keys.sort();
            assert_eq!(keys, ["frontmatter", "resources", "uri"]);
            assert_eq!(skill(entry["uri"].as_str().unwrap()), Some(index));
            let get = answer(Method::Get(index));
            assert_eq!(
                get,
                json!({"resultType":"complete","skill":entry,"ttlMs":0,"cacheScope":"private"})
            );
            // The manifest lists SKILL.md first, then every other file exactly once.
            let resources = entry["resources"].as_array().unwrap();
            assert_eq!(resources[0]["uri"], entry["uri"]);
            let mut uris: Vec<_> = resources.iter().map(|r| &r["uri"]).collect();
            uris.sort_by_key(|uri| uri.as_str());
            uris.dedup();
            assert_eq!(uris.len(), resources.len());
        }
        assert_eq!(
            answer(Method::ListResources),
            json!({"resultType":"complete","resources":[],"ttlMs":0,"cacheScope":"private"})
        );
        assert_eq!(
            answer(Method::ListTemplates),
            json!({"resultType":"complete","resourceTemplates":[],"ttlMs":0,"cacheScope":"private"})
        );
    }

    /// Every manifest digest and size is the served bytes' (#1437 acceptance), and a
    /// read returns the embedded file byte for byte as Markdown.
    #[test]
    fn digests_and_sizes_match_the_served_bytes() {
        for entry in answer(Method::List)["skills"].as_array().unwrap() {
            for resource in entry["resources"].as_array().unwrap() {
                let uri = resource["uri"].as_str().unwrap();
                let (skill, file) = super::file(uri).unwrap();
                let read = answer(Method::Read(skill, file));
                assert_eq!(read["contents"][0]["mimeType"], "text/markdown");
                let text = read_text(uri);
                assert_eq!(text, SKILLS[skill].files[file].1);
                assert_eq!(resource["size"], text.len());
                let digest = resource["digest"].as_str().unwrap();
                let hex = digest.strip_prefix("sha256:").unwrap();
                assert!(
                    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                );
                assert_eq!(hex, hex::encode(Sha256::digest(text.as_bytes())));
            }
        }
    }

    #[test]
    fn unknown_uris_resolve_to_nothing() {
        assert_eq!(skill("skill://explore-checkout/SKILL.md"), Some(0));
        assert_eq!(
            file("skill://propose-rules/references/apps.md"),
            Some((3, 2))
        );
        for uri in [
            "skill://nope/SKILL.md",
            "skill://explore-checkout/OTHER.md",
            "skill://explore-checkout/",
            "skill://explore-checkout",
            "skill://propose-rules/references",
            "skill://propose-rules/references/",
            "skill://propose-rules/../explore-checkout/SKILL.md",
            "skill://explore-checkoutx/SKILL.md",
            "file:///SKILL.md",
            "",
        ] {
            assert_eq!(file(uri), None, "{uri}");
            assert_eq!(skill(uri), None, "{uri}");
        }
        // skills/get names a skill by its SKILL.md, never by another file.
        assert_eq!(skill("skill://propose-rules/references/apps.md"), None);
    }

    /// Agent Skills packaging: frontmatter with a valid `name` equal to the directory and
    /// a bounded `description`, written in the plain-scalar YAML subset `frontmatter`
    /// reads, inside Claude Code's limits (100 skills, 100 KB per file, 400 KB per skill).
    #[test]
    fn skills_are_valid_agent_skills_within_client_limits() {
        assert!(SKILLS.len() <= 100);
        for skill in &SKILLS {
            let name = skill.name;
            assert!(
                (1..=64).contains(&name.len())
                    && name
                        .bytes()
                        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
                    && !name.starts_with('-')
                    && !name.ends_with('-')
                    && !name.contains("--"),
                "{name}"
            );
            let text = skill.files[0].1;
            let block = text
                .strip_prefix("---\n")
                .and_then(|rest| rest.split_once("\n---\n"))
                .unwrap()
                .0;
            let keys: Vec<_> = block
                .lines()
                .map(|line| line.split_once(": ").unwrap().0)
                .collect();
            assert_eq!(keys, ["name", "description"], "{name}");
            for line in block.lines() {
                let value = line.split_once(": ").unwrap().1;
                assert!(
                    !value.is_empty()
                        && value.trim() == value
                        && !value.contains(": ")
                        && !value.contains(" #")
                        && !value.starts_with(|c: char| "-?:,[]{}#&*!|>'\"%@`".contains(c)),
                    "{name}: not a plain YAML scalar: {value}"
                );
            }
            let frontmatter = frontmatter(text);
            assert_eq!(frontmatter["name"], name);
            let description = frontmatter["description"].as_str().unwrap();
            assert!((1..=1024).contains(&description.chars().count()));
            let mut total = 0;
            for (path, text) in skill.files {
                assert!(text.len() <= 100 * 1024 / 2, "{name}/{path} is too large");
                total += text.len();
            }
            assert!(total <= 400 * 1024 / 2, "{name} is too large");
        }
    }

    /// #1597: a skill names only tools of the default catalog, or the proposal prompt.
    #[test]
    fn skills_name_only_default_catalog_tools() {
        for skill in &SKILLS {
            for (path, text) in skill.files {
                for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
                    if word.starts_with("trellis_")
                        && word != super::super::architecture::PROMPT_NAME
                    {
                        assert!(
                            super::super::catalog::ToolSet::Default.allows(word),
                            "{}/{path}: {word} is not in the default catalog",
                            skill.name
                        );
                    }
                }
            }
        }
    }

    /// Each read fits the ordinary response cap with room to spare.
    #[test]
    fn every_read_fits_the_response_cap() {
        for (index, skill) in SKILLS.iter().enumerate() {
            for file in 0..skill.files.len() {
                let id = json!("a".repeat(254));
                let line =
                    json!({"jsonrpc":"2.0","id":id,"result":answer(Method::Read(index, file))});
                assert!(
                    serde_json::to_vec(&line).unwrap().len() + 1
                        < super::super::wire::RESPONSE_BYTES / 2
                );
            }
        }
        let list = json!({"jsonrpc":"2.0","id":1,"result":answer(Method::List)});
        assert!(serde_json::to_vec(&list).unwrap().len() < super::super::wire::RESPONSE_BYTES / 4);
    }
}
