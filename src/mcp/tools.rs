//! Closed application DTO validation and read-only tool envelopes.
use super::{IdentityError, OpenedWorkspace, wire};
use crate::daemon::registry::SelectionError;
use serde_json::{Value, json};
use std::borrow::Cow;

#[derive(Debug)]
pub struct PreparedTool {
    pub name: String,
    pub response: Value,
    /// False for invalid application fields: their errors precede workspace verification.
    pub valid_arguments: bool,
    pub id: Value,
    pub modern: bool,
    pub answered: bool,
}
fn closed(o: &serde_json::Map<String, Value>, fields: &[&str], required: &[&str]) -> bool {
    o.keys().all(|k| fields.contains(&k.as_str())) && required.iter().all(|k| o.contains_key(*k))
}
fn string(v: Option<&Value>) -> Option<&str> {
    v?.as_str()
}
fn valid_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && [8, 13, 18, 23].iter().all(|i| b[*i] == b'-')
        && b.iter().enumerate().all(|(i, x)| {
            [8, 13, 18, 23].contains(&i) || x.is_ascii_digit() || (b'a'..=b'f').contains(x)
        })
        && b.iter()
            .enumerate()
            .any(|(i, x)| ![8, 13, 18, 23].contains(&i) && *x != b'0')
}
fn hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn basis(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    closed(
        o,
        &["indexGeneration", "indexRevision"],
        &["indexGeneration", "indexRevision"],
    ) && string(o.get("indexGeneration")).is_some_and(valid_uuid)
        && o.get("indexRevision").and_then(wire::uint).is_some()
}
fn expected_basis(o: &serde_json::Map<String, Value>) -> bool {
    o.get("expectedBasis").is_none_or(basis)
}
fn limit(o: &serde_json::Map<String, Value>) -> Result<(), &'static str> {
    match o.get("limit") {
        None => Ok(()),
        Some(v) => match wire::uint(v) {
            Some(1..=50) => Ok(()),
            Some(_) => Err("range_too_large"),
            None => Err("invalid_request"),
        },
    }
}
/// An architecture page offset is any safe UInt; one past the result is
/// `range_too_large` once the result is known.
fn offset(o: &serde_json::Map<String, Value>) -> Result<(), &'static str> {
    match o.get("offset") {
        Some(value) if wire::uint(value).is_none() => Err("invalid_request"),
        _ => Ok(()),
    }
}
/// A failed argument validation (#769): its typed code and, for `invalid_request`, the
/// server-authored message that names the failing field and the shape it expects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejection {
    pub code: &'static str,
    pub message: Option<Cow<'static, str>>,
}
/// The message of an argument naming no field this tool accepts, before the field (#1673).
const UNKNOWN_FIELD: &str = "Invalid tool arguments: a field is not in this tool's inputSchema";
/// At most this many bytes of an unknown field's name, escaped and with any `…`, are quoted
/// back (#1673).
const UNKNOWN_FIELD_NAME_BYTES: usize = 64;
/// One character of an unknown field's name as it is quoted: JSON's escapes, and `\uXXXX`
/// for the controls JSON leaves literal (DEL and the C1 range), so no control character
/// reaches the message.
fn quoted_char(c: char) -> String {
    if matches!(c, '\u{7f}'..='\u{9f}') {
        return format!("\\u{:04x}", u32::from(c));
    }
    let escaped = serde_json::to_string(&c.to_string()).expect("a string serializes");
    escaped[1..escaped.len() - 1].to_owned()
}
/// An unknown field's message names it and lists the fields the tool accepts (#1673), so a
/// caller that guessed a field can correct the call. The name is caller text: it is escaped
/// by [`quoted_char`] and, with the `…` that marks a cut, kept within
/// [`UNKNOWN_FIELD_NAME_BYTES`], cut between characters.
fn unknown_field(field: &str, accepted: &[&str]) -> String {
    const MARK: &str = "…";
    let pieces: Vec<String> = field.chars().map(quoted_char).collect();
    let mut quoted = String::new();
    if pieces.iter().map(String::len).sum::<usize>() <= UNKNOWN_FIELD_NAME_BYTES {
        quoted = pieces.concat();
    } else {
        for piece in &pieces {
            if quoted.len() + piece.len() + MARK.len() > UNKNOWN_FIELD_NAME_BYTES {
                break;
            }
            quoted.push_str(piece);
        }
        quoted.push_str(MARK);
    }
    format!(
        "Invalid tool arguments: field \"{quoted}\" is not in this tool's inputSchema; accepted: {}",
        accepted.join(", ")
    )
}
type Args = serde_json::Map<String, Value>;
/// How a successful result is counted in its text summary: the count and its plural noun.
enum Summary {
    /// The summed lengths of arrays under `data`, each a path and what it holds.
    Count(
        &'static [(&'static [&'static str], &'static str)],
        &'static str,
    ),
    /// A count computed from the envelope.
    Custom(fn(&Value) -> usize, &'static str),
}
impl Summary {
    fn count(&self, envelope: &Value) -> (usize, &'static str) {
        match self {
            Summary::Count(arrays, noun) => (
                arrays
                    .iter()
                    .map(|(path, what)| {
                        path.iter()
                            .fold(&envelope["data"], |value, key| &value[*key])
                            .as_array()
                            .expect(what)
                            .len()
                    })
                    .sum(),
                noun,
            ),
            Summary::Custom(count, noun) => (count(envelope), noun),
        }
    }
}
/// One known tool: its accepted and required argument fields, the validator of its own
/// fields, and how its result is summarized.
struct ToolSpec {
    name: &'static str,
    fields: &'static [&'static str],
    required: &'static [&'static str],
    validate: fn(&Args, &Reject) -> Result<(), Rejection>,
    summary: Summary,
}
/// Every tool, in catalog order.
const SPECS: [&ToolSpec; 3] = [&EXPLORE_SPEC, &SEARCH_SPEC, &SHOW_SPEC];
fn spec(name: &str) -> Option<&'static ToolSpec> {
    SPECS.into_iter().find(|spec| spec.name == name)
}
const SHOW_SPEC: ToolSpec = ToolSpec {
    name: super::show::NAME,
    fields: &[
        "schemaVersion",
        "target",
        "kind",
        "view",
        "line",
        "workspace",
        "expectedBasis",
    ],
    required: &["schemaVersion", "target"],
    validate: show_args,
    // Its summary names the outcome instead (`show::summary`).
    summary: Summary::Count(&[], "targets"),
};
fn show_args(o: &Args, r: &Reject) -> Result<(), Rejection> {
    use super::show_target::{KINDS, VIEWS};
    if string(o.get("target")).is_none_or(str::is_empty) {
        return Err(r.bad("target"));
    }
    let one_of = |field: &'static str, values: &[&str]| match o.get(field) {
        None => Ok(None),
        Some(value) => string(Some(value))
            .filter(|value| values.contains(value))
            .map(Some)
            .ok_or_else(|| r.bad(field)),
    };
    let kind = one_of("kind", &KINDS)?;
    let view = one_of("view", &VIEWS)?;
    if o.get("line")
        .is_some_and(|line| wire::uint(line).is_none_or(|line| line < 1))
    {
        return Err(r.bad("line"));
    }
    // A `line` is what asks for a file's source, and nothing else takes one.
    let source = o.contains_key("line");
    if kind.is_some_and(|kind| (kind == "file") != source)
        || view.is_some_and(|view| (view == "source") != source)
    {
        return Err(r.bad("line:target"));
    }
    Ok(())
}
const EXPLORE_SPEC: ToolSpec = ToolSpec {
    name: super::explore::NAME,
    fields: &[
        "schemaVersion",
        "workspace",
        "target",
        "kind",
        "aspects",
        "paths",
        "detail",
        "limit",
        "offset",
        "expectedBasis",
        "instance",
        "metric",
        "depth",
    ],
    required: &["schemaVersion", "target"],
    validate: explore_args,
    summary: Summary::Custom(explore_count, "rows"),
};
const SEARCH_SPEC: ToolSpec = ToolSpec {
    name: super::target_search::NAME,
    fields: &[
        "schemaVersion",
        "query",
        "workspace",
        "match",
        "role",
        "app",
        "limit",
        "expectedBasis",
    ],
    required: &["schemaVersion", "query"],
    validate: search_args,
    summary: Summary::Count(&[(&["hits"], "search hits")], "hits"),
};
fn search_args(o: &Args, r: &Reject) -> Result<(), Rejection> {
    let mode = super::target_search::mode(o).ok_or_else(|| r.bad("match"))?;
    query(o, r, super::target_search::QUERY_BYTES)?;
    if mode == "name" {
        query(o, r, FIND_QUERY_BYTES).map_err(|_| r.bad("query:name"))?;
        // W2 has no role filter, so no `role` value is right here.
        if o.contains_key("role") {
            return Err(r.bad("role:name"));
        }
    } else {
        role(o, r)?;
    }
    limit(o).map_err(|code| r.coded("limit", code))
}
fn explore_count(envelope: &Value) -> usize {
    envelope["data"]["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|section| section["rows"].as_array().map_or(0, Vec::len))
        .sum()
}
/// An endpoint candidate's `identity`: `{ordinal, configuration}`, the configuration the rules
/// file's descriptor (`rules::descriptor`), or null without a rules file.
fn endpoint_instance(instance: &Value) -> bool {
    let fields = ["ordinal", "configuration"];
    let described = ["path", "source", "contentHash"];
    instance.as_object().is_some_and(|instance| {
        closed(instance, &fields, &fields)
            && instance
                .get("ordinal")
                .and_then(super::wire::uint)
                .is_some()
            && (instance["configuration"].is_null()
                || instance["configuration"].as_object().is_some_and(|rules| {
                    closed(rules, &described, &described)
                        && rules["path"] == crate::rules::RULES_PATH
                        && rules["source"] == "checkout-config"
                        && string(rules.get("contentHash")).is_some_and(hash)
                }))
    })
}
fn explore_args(o: &Args, r: &Reject) -> Result<(), Rejection> {
    if !o
        .get("target")
        .and_then(Value::as_str)
        .is_some_and(|target| !target.is_empty())
    {
        return Err(r.bad("target"));
    }
    if !o.get("kind").is_none_or(|kind| {
        kind.as_str()
            .is_some_and(|kind| super::explore::KINDS.contains(&kind))
    }) {
        return Err(r.bad("kind"));
    }
    // #1705: a rule instance, as a rules row's `nextCall` gives it: the explain target and
    // destination of the rule `target` names, with the bounds `trellis rules explain` takes.
    if let Some(instance) = o.get("instance")
        && o.get("kind").is_some_and(|kind| kind == "endpoint")
    {
        // #1783: an endpoint candidate's `identity`. Its ordinal is local to one index and
        // one rules file, so it means nothing without the basis it was answered at.
        if !endpoint_instance(instance) || !o.contains_key("expectedBasis") {
            return Err(r.bad("instance"));
        }
    } else if !o.get("instance").is_none_or(|instance| {
        o.get("kind").is_none_or(|kind| kind == "rule")
            && o.get("target")
                .and_then(Value::as_str)
                .is_some_and(|rule| rule.len() <= 256)
            && instance.as_object().is_some_and(|fields| {
                fields
                    .keys()
                    .all(|key| matches!(key.as_str(), "target" | "destination" | "groupBy"))
                    && fields
                        .get("target")
                        .is_some_and(super::architecture::valid_identity)
                    && fields
                        .get("destination")
                        .is_none_or(super::architecture::valid_destination)
                    // #1903: the instance's references, summed by declaration.
                    && fields.get("groupBy").is_none_or(|by| by == "declaration")
            })
    }) {
        return Err(r.bad("instance"));
    }
    if !o.get("aspects").is_none_or(|value| {
        value.as_array().is_some_and(|aspects| {
            !aspects.is_empty()
                && aspects.iter().enumerate().all(|(index, aspect)| {
                    aspect
                        .as_str()
                        .is_some_and(|aspect| super::explore::ASPECTS.contains(&aspect))
                        && !aspects[..index].contains(aspect)
                })
        })
    }) {
        return Err(r.bad("aspects"));
    }
    if !o.get("detail").is_none_or(|detail| {
        detail
            .as_str()
            .is_some_and(|detail| super::explore::DETAILS.contains(&detail))
    }) {
        return Err(r.bad("detail"));
    }
    if !o.get("metric").is_none_or(|metric| {
        metric.as_str().is_some_and(|metric| {
            metric
                .parse::<crate::metrics_ranked::RankedMetric>()
                .is_ok()
        }) && o
            .get("aspects")
            .and_then(Value::as_array)
            .is_some_and(|aspects| aspects.iter().any(|aspect| aspect == "metrics"))
    }) {
        return Err(r.bad("metric"));
    }
    // #1783: a directory view's depth; without `structure` it would be silently ignored.
    if !o.get("depth").is_none_or(|depth| {
        super::wire::uint(depth).is_some_and(|depth| (1..=32).contains(&depth))
            && o.get("aspects")
                .and_then(Value::as_array)
                .is_some_and(|aspects| aspects.iter().any(|aspect| aspect == "structure"))
    }) {
        return Err(r.bad("depth"));
    }
    if o.contains_key("offset")
        && o.get("aspects").and_then(Value::as_array).map(Vec::len) != Some(1)
    {
        return Err(r.bad("offset"));
    }
    if o.get("offset")
        .and_then(super::wire::uint)
        .is_some_and(|offset| offset > 0)
        && o.get("aspects")
            .and_then(Value::as_array)
            .is_some_and(|aspects| aspects.iter().any(|aspect| aspect == "metrics"))
        && !o.contains_key("expectedBasis")
    {
        return Err(r.bad("offset"));
    }
    if !o.get("paths").is_none_or(|paths| {
        paths.as_array().is_some_and(|paths| {
            paths.iter().all(|path| {
                path.as_str()
                    .is_some_and(crate::references::valid_path_glob)
            })
        })
    }) {
        return Err(r.bad("paths"));
    }
    page(o, r)
}
/// The catalog's own spelling of a tool or prompt `name`, for a label that must never echo
/// a caller's text (#1442).
pub fn known_name(name: &str) -> Option<&'static str> {
    spec(name).map(|spec| spec.name).or_else(|| {
        (name == super::architecture::PROMPT_NAME).then_some(super::architecture::PROMPT_NAME)
    })
}
/// The accepted and required argument fields of a known tool.
#[cfg(test)]
fn fields(name: &str) -> (&'static [&'static str], &'static [&'static str]) {
    let spec = spec(name).expect("known tool name");
    (spec.fields, spec.required)
}
/// The static `invalid_request` message for one failing field of `name` (#769). Server
/// text only: it never echoes the caller's arguments or repository content.
fn field_message(name: &str, field: &str) -> &'static str {
    match (name, field) {
        (_, "arguments") => "Tool arguments must be a JSON object",
        (_, "schemaVersion") => "`schemaVersion` must be 1",
        (_, "workspace") => {
            "`workspace` must be an absolute checkout path string of at most 4096 bytes"
        }
        (_, "expectedBasis") => {
            "`expectedBasis` must be the evidenceBasis object of an earlier result: \
             {indexGeneration, indexRevision}"
        }
        (_, "limit") => "`limit` must be an integer from 1 to 50",
        ("trellis_explore", "offset") => {
            "`offset` must be a non-negative integer with exactly one aspect; above 0, \
             \"metrics\" also needs `expectedBasis`"
        }
        ("trellis_explore", "target") => {
            "`target` must be a nonempty literal selector: an indexed one or, with kind \"file\", \
             also the path of a file that isn't indexed yet"
        }
        ("trellis_show", "target") => {
            "`target` must be a nonempty literal selector of an indexed symbol or file, as \
             trellis_explore takes it"
        }
        ("trellis_show", "kind") => "`kind` must be \"symbol\" or \"file\"",
        ("trellis_show", "line:target") => {
            "`line` goes with a file's \"source\" view, which needs it; a symbol takes \
             \"sequence\" or \"class\""
        }
        ("trellis_explore", "kind") => {
            "`kind` must be symbol, file, directory, endpoint, layer, app, rule or workspace"
        }
        ("trellis_explore", "instance") => {
            "`instance` must be a rule instance as a rules row's nextCall gives it: {target, \
             destination?}, with groupBy \"declaration\" to sum its references by declaration, \
             for a rule `target` of at most 256 bytes and kind \"rule\" or none; \
             or, with kind \"endpoint\" and expectedBasis, an endpoint candidate's identity"
        }
        ("trellis_explore", "aspects") => {
            "`aspects` must be a nonempty array of distinct exploration aspects"
        }
        ("trellis_explore", "detail") => "`detail` must be \"compact\" or \"full\"",
        ("trellis_explore", "metric") => {
            "`metric` must be cognitive, cyclomatic, loc or parameters, with explicit \
             aspects containing \"metrics\""
        }
        ("trellis_explore", "depth") => {
            "`depth` must be an integer from 1 to 32, with explicit aspects containing \
             \"structure\""
        }
        (_, "paths") => {
            "`paths` must be an array of anchored source path globs, each at most 4096 bytes"
        }
        // A client that stringifies an object argument is told so (#769).
        (_, "expectedBasis:string") => {
            "`expectedBasis` must be a JSON object (got a string): the evidenceBasis object \
             of an earlier result, {indexGeneration, indexRevision}"
        }
        (_, "query") => "`query` must be a nonempty string of at most 1024 bytes",
        (_, "match") => "`match` must be \"auto\", \"name\" or \"meaning\"",
        (_, "query:name") => {
            "`query` must be a nonempty string of at most 256 bytes with `match` \"name\""
        }
        (_, "role:name") => {
            "`role` goes only with `match` \"auto\" or \"meaning\": name matching has no role filter"
        }
        (_, "role") => "`role` must be \"any\", \"production\" or \"test\"",
        ("trellis_search", "app") => super::target_search::APP_FIELD,
        (_, "view") => "`view` must be \"sequence\", \"class\" or \"source\"",
        (_, "line") => "`line` must be a line number from 1",
        _ => UNKNOWN_FIELD,
    }
}
/// Argument validation is independent of workspace state. A malformed UInt is an invalid
/// request even if its numeric value would exceed a narrower application cap.
pub fn validate(name: &str, args: Option<&Value>) -> Result<(), &'static str> {
    check(name, args).map_err(|rejection| rejection.code)
}
/// The tool and arguments under validation, for building its rejections.
struct Reject<'a> {
    name: &'a str,
    args: Option<&'a Value>,
}
impl Reject<'_> {
    /// An `invalid_request` names its field.
    fn bad(&self, field: &str) -> Rejection {
        Rejection {
            code: "invalid_request",
            message: Some(Cow::Borrowed(field_message(self.name, field))),
        }
    }
    /// An object field that arrived as a string says so (#769).
    fn object(&self, field: &'static str, stringified: &'static str) -> Rejection {
        if string_field(self.args, field) {
            self.bad(stringified)
        } else {
            self.bad(field)
        }
    }
    /// An `invalid_request` names its field; another code keeps its own message.
    fn coded(&self, field: &'static str, code: &'static str) -> Rejection {
        if code == "invalid_request" {
            self.bad(field)
        } else {
            Rejection {
                code,
                message: None,
            }
        }
    }
}
/// [`validate`], with the failing field's message (#769). The order is the contract:
/// unknown field, missing field, the shared fields, the tool's own, then `workspace`.
pub fn check(name: &str, args: Option<&Value>) -> Result<(), Rejection> {
    let Some(spec) = spec(name) else {
        return Err(Rejection {
            code: "invalid_request",
            message: None,
        });
    };
    let r = Reject { name, args };
    let Some(o) = args.and_then(Value::as_object) else {
        return Err(r.bad("arguments"));
    };
    // An unknown field fails even once a missing one is added, so it is named first.
    if let Some(unknown) = o.keys().find(|key| !spec.fields.contains(&key.as_str())) {
        return Err(Rejection {
            code: "invalid_request",
            message: Some(Cow::Owned(unknown_field(unknown, spec.fields))),
        });
    }
    if let Some(missing) = spec.required.iter().find(|field| !o.contains_key(**field)) {
        return Err(r.bad(missing));
    }
    common_fields(o, &r)?;
    (spec.validate)(o, &r)?;
    if workspace_field(o).is_err() {
        return Err(r.bad("workspace"));
    }
    Ok(())
}
/// The fields that mean the same wherever a tool accepts them.
fn common_fields(o: &Args, r: &Reject) -> Result<(), Rejection> {
    if o.get("schemaVersion").and_then(wire::uint) != Some(1) {
        return Err(r.bad("schemaVersion"));
    }
    if !expected_basis(o) {
        return Err(r.object("expectedBasis", "expectedBasis:string"));
    }
    // #851: `app` is one nonempty string wherever a tool accepts it.
    if !o.get("app").is_none_or(|app| bounded_text(Some(app))) {
        return Err(r.bad("app"));
    }
    Ok(())
}
/// `limit`, then `offset`.
fn page(o: &Args, r: &Reject) -> Result<(), Rejection> {
    limit(o).map_err(|code| r.coded("limit", code))?;
    offset(o).map_err(|code| r.coded("offset", code))
}

/// A present `query` of 1 to `max_bytes` bytes.
fn query(o: &Args, r: &Reject, max_bytes: usize) -> Result<(), Rejection> {
    let q = string(o.get("query")).ok_or_else(|| r.bad("query"))?;
    if q.is_empty() || q.len() > max_bytes {
        return Err(r.bad("query"));
    }
    Ok(())
}
pub(super) const FIND_QUERY_BYTES: usize = 256;

/// A search `role`: absent, `any`, `production` or `test`.
fn role(o: &Args, r: &Reject) -> Result<(), Rejection> {
    if o.get("role")
        .is_none_or(|role| matches!(role.as_str(), Some("any" | "production" | "test")))
    {
        Ok(())
    } else {
        Err(r.bad("role"))
    }
}
/// A string of 1 to 4096 bytes (#851).
fn bounded_text(value: Option<&Value>) -> bool {
    string(value).is_some_and(|text| !text.is_empty() && text.len() <= 4096)
}
/// Whether `field` of the arguments is a JSON string.
fn string_field(args: Option<&Value>, field: &str) -> bool {
    args.and_then(|args| args.get(field))
        .is_some_and(Value::is_string)
}
fn workspace_field(o: &serde_json::Map<String, Value>) -> Result<(), &'static str> {
    if o.get("workspace")
        .is_some_and(|value| value.as_str().is_none_or(|path| path.len() > 4096))
    {
        return Err("invalid_request");
    }
    Ok(())
}

fn details(code: &str) -> (&'static str, bool) {
    match code {
        "invalid_request" => ("Invalid tool arguments", false),
        "range_too_large" => ("Requested range is too large", false),
        "unsupported_encoding" => ("Unsupported source encoding", false),
        "revision_conflict" => ("Revision conflict", false),
        "index_not_ready" => ("Index is not ready", true),
        "not_found" => ("Not found", false),
        "unsupported_target" => ("Explore does not support this target", false),
        "too_many_requests" => ("Too many requests", true),
        "deadline_exceeded" => ("Deadline exceeded", true),
        "rebuild_in_progress" => ("Index is being rebuilt; retry after it finishes", true),
        "root_changed" => ("Workspace root changed", false),
        "store_unavailable" => ("Store is unavailable", false),
        "checkout_capacity" => ("Checkout capacity reached", true),
        "daemon_unavailable" => ("Daemon is unavailable", true),
        "daemon_stopping" => ("Daemon is stopping; retry once it has exited", true),
        "outcome_unknown" => ("Outcome unknown; inspect request status", false),
        // Owner ruling 2026-11-18 (#1119 follow-up): the same document is refused on every
        // run, so a retry cannot help. `failure_for` names the bound.
        "input_bounds_exceeded" => ("Document is beyond a deterministic input bound", false),
        "invalid_rules" => ("Invalid architecture rules", false),
        // #769: point at the prompt that drafts the missing file.
        "rules_not_found" => (
            "No .trellis/rules.toml. Ask the user to run the `trellis_propose_rules` MCP \
             prompt (in Claude Code: /mcp__trellis__trellis_propose_rules) to draft one \
             for review.",
            false,
        ),
        "bounded_work" => ("Architecture projection work bound exceeded", false),
        "response_too_large" => ("Architecture result is too large", false),
        "building" => (
            "Architecture is being computed for this revision; retry shortly",
            true,
        ),
        _ => ("Store is unavailable", false),
    }
}
/// The error-text prefix of a document beyond a deterministic input bound.
pub(crate) const INPUT_BOUNDS_PREFIX: &str = "input_bounds_exceeded: ";

/// The error-text prefix of a read over a work bound.
pub(crate) const BOUNDED_WORK_PREFIX: &str = "bounded_work: ";

/// The public message of a read over a work bound: the fixed text, then the bound it hit
/// and, where the read measured one, the observed value (the error text after its code,
/// #1321, as the #1119 follow-up does for `input_bounds_exceeded`). `None` when no cause
/// of `error` names a bound.
pub(crate) fn bounded_work_message(error: &anyhow::Error) -> Option<String> {
    error.chain().find_map(|cause| {
        cause
            .to_string()
            .strip_prefix(BOUNDED_WORK_PREFIX)
            .map(|bound| format!("{}: {bound}", details("bounded_work").0))
    })
}

/// [`failure`] for a failed read's `error`: an `input_bounds_exceeded` or `bounded_work`
/// message names the bound it hit (the error text after its code); every other code keeps
/// its fixed message.
pub fn failure_for(id: &Value, code: &str, error: &anyhow::Error) -> Value {
    let mut envelope = failure(id, code);
    if code == "input_bounds_exceeded"
        && let Some(bound) = error.to_string().strip_prefix(INPUT_BOUNDS_PREFIX)
    {
        envelope["error"]["message"] = json!(format!("Document is beyond an input bound: {bound}"));
    }
    if code == "bounded_work"
        && let Some(message) = bounded_work_message(error)
    {
        envelope["error"]["message"] = json!(message);
    }
    envelope
}
/// The answer for a checkout without a head whose startup has reached its failure limit
/// (#401): repeating the call can't help until the cause in `blocker` is gone.
pub fn index_keeps_failing(id: &Value, blocker: &str) -> Value {
    let mut envelope = failure(id, "store_unavailable");
    envelope["error"]["message"] = json!(format!("The index can't be built: {blocker}"));
    envelope
}
pub fn failure(id: &Value, code: &str) -> Value {
    let (message, retryable) = details(code);
    json!({"schemaVersion":1,"requestId":id,"error":{
      "code":code,"message":message,"retryable":retryable,
      "currentBasis":null,"currentContentHash":null}})
}
/// A finished answer over the response cap, as that one call's typed failure (#930). It
/// keeps the answer's attribution (`workspace`, `catchingUp`) and its `evidenceBasis` as the
/// current basis. It is retryable only while the answering workspace is catching up, when
/// what the answer reports may still change; otherwise the same request answers the same.
pub fn response_too_large(id: &Value, answer: &Value) -> Value {
    let mut envelope = failure(id, "response_too_large");
    envelope["error"]["message"] =
        json!("Result exceeds the 65,536-byte response cap; narrow the request");
    if let Some(basis) = answer
        .get("evidenceBasis")
        .filter(|basis| basis.is_object())
    {
        envelope["error"]["currentBasis"] = basis.clone();
    }
    if let Some(workspace) = answer.get("workspace") {
        let catching_up = answer.get("catchingUp") == Some(&json!(true));
        envelope["error"]["retryable"] = json!(catching_up);
        envelope["workspace"] = workspace.clone();
        envelope["catchingUp"] = json!(catching_up);
    }
    envelope
}
pub fn attempted(value: &Value) -> Value {
    if let Some(path) = value.as_str() {
        let mut end = path.len().min(256);
        while !path.is_char_boundary(end) {
            end -= 1;
        }
        json!({"kind":"path","value":&path[..end],"utf8Bytes":path.len(),"truncated":end<path.len()})
    } else {
        let kind = match value {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
            Value::String(_) => unreachable!(),
        };
        json!({"kind":"invalid_type","jsonType":kind})
    }
}
pub fn selection_failure(id: &Value, error: SelectionError, value: &Value) -> Value {
    let mut envelope = failure(id, error.code());
    envelope["error"]["message"] = json!("Workspace selection failed");
    envelope["error"]["retryable"] = json!(error.retryable());
    envelope["error"]["reason"] = json!(error.reason());
    envelope["error"]["attemptedWorkspace"] = attempted(value);
    envelope
}
/// An admission failure has no answering workspace, only the bounded attempted
/// one (the selection or the launch workspace path).
pub(crate) fn admission_failure(
    id: &Value,
    reason: super::admission::Failure,
    attempted_workspace: &Value,
) -> Value {
    let mut envelope = failure(id, reason.code());
    if let Some(message) = reason.message() {
        envelope["error"]["message"] = json!(message);
    }
    envelope["error"]["attemptedWorkspace"] = attempted(attempted_workspace);
    envelope
}
pub fn attributed_root(mut envelope: Value, root: &std::path::Path, catching_up: bool) -> Value {
    envelope["workspace"] = json!(root);
    envelope["catchingUp"] = json!(catching_up);
    envelope
}
pub fn attributed(envelope: Value, workspace: &OpenedWorkspace, catching_up: bool) -> Value {
    attributed_root(envelope, workspace.root(), catching_up)
}
pub fn resolved_root_changed(
    name: &str,
    id: &Value,
    root: &std::path::Path,
    catching_up: bool,
    modern: bool,
) -> Value {
    result(
        name,
        attributed_root(failure(id, "root_changed"), root, catching_up),
        modern,
    )
}
/// The text summary bound, in UTF-8 bytes.
pub(crate) const SUMMARY_BYTES: usize = 512;

/// A failure's text summary. A client that surfaces only the text of a failed call (code
/// mode drops its `structuredContent`, #1671) still gets the lookup guidance: as many
/// leading `error.candidates` as fit, then `error.alternative`, each as the
/// `{"kind","target"}` object the envelope carries, within [`SUMMARY_BYTES`].
fn failure_text(name: &str, error: &Value) -> String {
    let mut text = format!(
        "{name} failed: {}: {}",
        error["code"].as_str().expect("typed failure code"),
        error["message"]
            .as_str()
            .expect("sanitized failure message")
    );
    let alternative = error
        .get("alternative")
        .map(|alternative| format!("; alternative (kind, target): {alternative}"))
        .filter(|alternative| text.len() + alternative.len() <= SUMMARY_BYTES)
        .unwrap_or_default();
    let candidates: Vec<String> = error["candidates"]
        .as_array()
        .into_iter()
        .flatten()
        .map(Value::to_string)
        .collect();
    let line = |shown: usize| {
        let more = candidates.len() - shown;
        let more = if more == 0 {
            String::new()
        } else {
            format!(" (+{more} more in structuredContent)")
        };
        format!(
            "; candidates (kind, target): {}{more}",
            candidates[..shown].join(", ")
        )
    };
    // Candidates are ranked, so keep the longest prefix that fits. When not even the first
    // fits, still say how many there are rather than cutting a selector.
    if let Some(shown) = (1..=candidates.len())
        .rev()
        .find(|&shown| text.len() + line(shown).len() + alternative.len() <= SUMMARY_BYTES)
    {
        text.push_str(&line(shown));
    } else if !candidates.is_empty() {
        let count = match candidates.len() {
            1 => "; 1 candidate omitted (see structuredContent)".to_owned(),
            count => format!("; {count} candidates omitted (see structuredContent)"),
        };
        if text.len() + count.len() + alternative.len() <= SUMMARY_BYTES {
            text.push_str(&count);
        }
    }
    text.push_str(&alternative);
    text
}

/// Keep the full, schema-valid envelope in structuredContent. Text is only a
/// bounded display summary, not a second JSON representation of the evidence.
pub fn result(name: &str, envelope: Value, modern: bool) -> Value {
    if name == super::architecture::PROMPT_NAME {
        return super::architecture::prompt_result(envelope, modern);
    }
    let error = envelope.get("error").is_some();
    let text = if error {
        failure_text(name, &envelope["error"])
    } else {
        let (count, items) = if let Some(candidates) = envelope["data"]["candidates"]
            .as_array()
            .filter(|candidates| !candidates.is_empty())
        {
            (candidates.len(), "candidates")
        } else {
            spec(name)
                .expect("known tool name")
                .summary
                .count(&envelope)
        };
        let truncation = if envelope["truncated"] == true {
            let reason = envelope["truncationReason"]
                .as_str()
                .expect("truncation reason");
            format!(", truncated: {reason}")
        } else {
            String::new()
        };
        // A count of one takes the singular item word (#167): "1 match".
        let items = if count == 1 {
            items.strip_suffix('s').unwrap_or(items)
        } else {
            items
        };
        format!("{name}: {count} {items}{truncation}; full result in structuredContent.")
    };
    let text = if !error && name == super::show::NAME {
        super::show::summary(&envelope)
    } else {
        text
    };
    assert!(
        text.len() <= SUMMARY_BYTES,
        "tool summary exceeds 512 UTF-8 bytes"
    );
    let mut value = json!({"isError":error,"structuredContent":envelope,
        "content":[{"type":"text","text":text}]});
    if modern {
        value["resultType"] = json!("complete")
    }
    value
}
fn identity_error(error: IdentityError) -> &'static str {
    match error {
        IdentityError::RootChanged => "root_changed",
        IdentityError::StoreUnavailable => "store_unavailable",
    }
}
/// Build one envelope; the text is a display summary of the structured result.
pub fn prepare(
    name: &str,
    args: Option<&Value>,
    id: &Value,
    modern: bool,
    workspace: &OpenedWorkspace,
) -> PreparedTool {
    let validation = if name == super::architecture::PROMPT_NAME {
        Ok(())
    } else {
        check(name, args)
    };
    let valid_arguments = validation.is_ok();
    let invalid_workspace = args.and_then(Value::as_object).and_then(|object| {
        let value = object
            .get("workspace")?
            .as_str()
            .is_none_or(|path| path.len() > 4096);
        if !value {
            return None;
        }
        let mut without = object.clone();
        let attempted = without.remove("workspace")?;
        validate(name, Some(&Value::Object(without)))
            .ok()
            .map(|_| attempted)
    });
    let envelope = match validation {
        Err(rejection) => {
            let mut envelope = failure(id, rejection.code);
            if let Some(message) = rejection.message {
                envelope["error"]["message"] = json!(message);
            }
            if let Some(value) = invalid_workspace.as_ref() {
                envelope["error"]["attemptedWorkspace"] = attempted(value);
            }
            envelope
        }
        Ok(()) => attributed(
            match workspace.check() {
                Err(e) => failure(id, identity_error(e)),
                Ok(()) => failure(id, "index_not_ready"),
            },
            workspace,
            false,
        ),
    };
    PreparedTool {
        name: name.to_owned(),
        response: if name == super::architecture::PROMPT_NAME {
            json!({"structuredContent":envelope})
        } else {
            result(name, envelope, modern)
        },
        valid_arguments,
        id: id.clone(),
        modern,
        answered: valid_arguments,
    }
}
/// Run immediately before a valid known-tool outcome is committed to the wire.
/// Never override a malformed application's typed validation failure.
pub fn final_check(prepared: &mut PreparedTool, workspace: &OpenedWorkspace) {
    if prepared.valid_arguments
        && let Err(error) = workspace.check()
    {
        prepared.response = result(
            &prepared.name,
            attributed(
                failure(&prepared.id, identity_error(error)),
                workspace,
                false,
            ),
            prepared.modern,
        );
    }
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
