//! Codex `config.toml` edits (#1378), through `toml_edit`, which keeps comments, order and
//! formatting outside the edited table. Install appends `[mcp_servers.trellis]` (and, for a
//! layer that already declares `[hooks]` in TOML, a `[[hooks.UserPromptSubmit]]` group) after
//! every other table; uninstall removes exactly what install added. The result is re-parsed
//! and its value compared with the intended one before it is used.
use serde_json::Value;
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table};

const BOM: &str = "\u{feff}";

/// The file's text split into an optional byte order mark and the TOML.
fn split_bom(text: &str) -> (&str, &str) {
    match text.strip_prefix(BOM) {
        Some(rest) => (BOM, rest),
        None => ("", text),
    }
}

fn crlf(text: &str) -> bool {
    text.find('\n')
        .is_some_and(|at| at > 0 && text.as_bytes()[at - 1] == b'\r')
}

/// The value of a TOML document as JSON, for comparisons.
pub fn value(text: &str) -> Result<Value, String> {
    let (_, body) = split_bom(text);
    let parsed: toml::Table = toml::from_str(body).map_err(|error| error.message().to_owned())?;
    serde_json::to_value(parsed).map_err(|error| error.to_string())
}

fn parse(text: &str) -> Result<DocumentMut, String> {
    let (_, body) = split_bom(text);
    body.parse::<DocumentMut>()
        .map_err(|error| error.message().to_owned())
}

/// Render `doc` in the original file's byte order mark and line endings, and check that its
/// value is `expected`.
fn finish(original: &str, doc: &DocumentMut, expected: &Value) -> Result<String, String> {
    let (bom, _) = split_bom(original);
    let mut body = doc.to_string();
    if crlf(original) {
        // Inserted text uses LF; the file's own lines already end in CRLF.
        let mut out = String::with_capacity(body.len() + 64);
        let mut previous = '\0';
        for c in body.chars() {
            if c == '\n' && previous != '\r' {
                out.push('\r');
            }
            out.push(c);
            previous = c;
        }
        body = out;
    }
    let text = format!("{bom}{body}");
    if &value(&text).map_err(|error| format!("edit self-check failed: {error}"))? != expected {
        return Err("edit self-check failed: the value changed outside the entry".into());
    }
    Ok(text)
}

/// The largest table position in `table` and below.
fn max_position(table: &Table) -> isize {
    let mut max = table.position().unwrap_or(0);
    for (_, item) in table.iter() {
        match item {
            Item::Table(child) => max = max.max(max_position(child)),
            Item::ArrayOfTables(array) => {
                for child in array.iter() {
                    max = max.max(max_position(child));
                }
            }
            _ => {}
        }
    }
    max
}

fn string_array(values: &[String]) -> toml_edit::Array {
    let mut array = toml_edit::Array::new();
    for value in values {
        array.push(value.as_str());
    }
    array
}

/// The `[mcp_servers.trellis]` table install writes.
fn server_table(command: &str, args: &[String]) -> Table {
    let mut table = Table::new();
    table.insert("command", toml_edit::value(command));
    table.insert("args", toml_edit::value(string_array(args)));
    table
}

/// The current `mcp_servers.trellis` entry as JSON, if any.
pub fn server(text: &str) -> Result<Option<Value>, String> {
    Ok(value(text)?
        .get("mcp_servers")
        .and_then(|servers| servers.get("trellis"))
        .cloned())
}

/// The JSON value of the entry install writes, for comparisons.
pub fn server_value(command: &str, args: &[String]) -> Value {
    serde_json::json!({"command": command, "args": args})
}

/// `text` with `[mcp_servers.trellis]` set to `command` and `args`.
pub fn set_server(text: &str, command: &str, args: &[String]) -> Result<String, String> {
    let desired = server_value(command, args);
    if server(text)?.as_ref() == Some(&desired) {
        return Ok(text.to_owned());
    }
    let mut doc = parse(text)?;
    let mut expected = value(text)?;
    let next = max_position(doc.as_table()) + 1;
    let root = doc.as_table_mut();
    if !root.contains_key("mcp_servers") {
        let mut servers = Table::new();
        servers.set_implicit(true);
        root.insert("mcp_servers", Item::Table(servers));
    }
    let Some(servers) = root.get_mut("mcp_servers").and_then(Item::as_table_mut) else {
        return Err("`mcp_servers` is not a table".into());
    };
    let mut table = server_table(command, args);
    match servers.get("trellis") {
        Some(Item::Table(existing)) => {
            table.set_position(existing.position());
            *table.decor_mut() = existing.decor().clone();
        }
        Some(_) => return Err("`mcp_servers.trellis` is not a table".into()),
        None => table.set_position(Some(next)),
    }
    servers.insert("trellis", Item::Table(table));
    expected
        .as_object_mut()
        .ok_or("not a table")?
        .entry("mcp_servers")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or("`mcp_servers` is not a table")?
        .insert("trellis".into(), desired);
    finish(text, &doc, &expected)
}

/// `text` without `[mcp_servers.trellis]`, and without `mcp_servers` when that leaves an
/// implicit table empty.
pub fn remove_server(text: &str) -> Result<String, String> {
    if server(text)?.is_none() {
        return Ok(text.to_owned());
    }
    let mut doc = parse(text)?;
    let mut expected = value(text)?;
    let root = doc.as_table_mut();
    let Some(servers) = root
        .get_mut("mcp_servers")
        .and_then(Item::as_table_like_mut)
    else {
        return Err("`mcp_servers` is not a table".into());
    };
    servers.remove("trellis");
    let prune = servers.is_empty()
        && root
            .get("mcp_servers")
            .and_then(Item::as_table)
            .is_some_and(Table::is_implicit);
    let servers_value = expected
        .get_mut("mcp_servers")
        .and_then(Value::as_object_mut)
        .ok_or("`mcp_servers` is not a table")?;
    servers_value.remove("trellis");
    if prune {
        root.remove("mcp_servers");
        expected
            .as_object_mut()
            .ok_or("not a table")?
            .remove("mcp_servers");
    }
    finish(text, &doc, &expected)
}

/// A decor part's raw text, when it has one.
fn raw(part: Option<&toml_edit::RawString>) -> Option<String> {
    part.and_then(toml_edit::RawString::as_str)
        .map(str::to_owned)
}

/// Whether a table's decor holds a comment.
fn decor_comment(decor: &toml_edit::Decor) -> bool {
    [decor.prefix(), decor.suffix()]
        .into_iter()
        .any(|part| raw(part).is_some_and(|text| text.contains('#')))
}

/// Whether the document declares hooks in TOML (a `[hooks]` table in any form).
pub fn has_hooks(text: &str) -> Result<bool, String> {
    Ok(value(text)?.get("hooks").is_some())
}

/// The hook groups of `event` as JSON, as `hooks.json` spells them.
fn groups(value: &Value, event: &str) -> Vec<Value> {
    value
        .get("hooks")
        .and_then(|hooks| hooks.get(event))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// The first `(group, handler)` of `event` whose command carries `marker`, with its group.
pub fn find_hook(
    text: &str,
    event: &str,
    marker: &str,
) -> Result<Option<(usize, usize, Value)>, String> {
    let groups = groups(&value(text)?, event);
    Ok(super::hooks::find(&groups, marker)
        .map(|(group, handler)| (group, handler, groups[group].clone())))
}

fn handler_table(hook: &Value) -> Result<Table, String> {
    let mut handler = Table::new();
    let map = hook.as_object().ok_or("hook is not an object")?;
    for key in super::jsonc_edit::ordered_keys(map) {
        let value = &map[key];
        let item = match value {
            Value::String(text) => toml_edit::value(text.as_str()),
            Value::Number(number) => {
                toml_edit::value(number.as_i64().ok_or("hook number is not an integer")?)
            }
            _ => return Err("unsupported hook field".into()),
        };
        handler.insert(key.as_str(), item);
    }
    Ok(handler)
}

fn hooks_table(doc: &mut DocumentMut) -> Result<&mut dyn toml_edit::TableLike, String> {
    doc.as_table_mut()
        .get_mut("hooks")
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| "`hooks` is not a table".to_owned())
}

fn event_groups<'d>(
    hooks: &'d mut dyn toml_edit::TableLike,
    event: &str,
) -> Result<&'d mut ArrayOfTables, String> {
    hooks
        .get_mut(event)
        .and_then(Item::as_array_of_tables_mut)
        .ok_or_else(|| "hook event is not an array of tables".to_owned())
}

fn group_handlers(group: &mut Table) -> Result<&mut ArrayOfTables, String> {
    group
        .get_mut("hooks")
        .and_then(Item::as_array_of_tables_mut)
        .ok_or_else(|| "hook group has no `hooks` array of tables".to_owned())
}

fn expected_groups<'v>(expected: &'v mut Value, event: &str) -> Result<&'v mut Vec<Value>, String> {
    expected
        .get_mut("hooks")
        .and_then(Value::as_object_mut)
        .ok_or("`hooks` is not a table")?
        .entry(event)
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| "hook event is not an array".to_owned())
}

/// `text` with the hook carrying `marker` set to `hook` in `[[hooks.<event>]]`: replaced in
/// place when present, else in a new group after every other table.
pub fn set_hook(text: &str, event: &str, marker: &str, hook: &Value) -> Result<String, String> {
    let found = find_hook(text, event, marker)?;
    if let Some((_, handler, group)) = &found
        && group["hooks"][*handler] == *hook
    {
        return Ok(text.to_owned());
    }
    let mut doc = parse(text)?;
    let mut expected = value(text)?;
    let next = max_position(doc.as_table()) + 1;
    let hooks = hooks_table(&mut doc)?;
    if !hooks.contains_key(event) {
        hooks.insert(event, Item::ArrayOfTables(ArrayOfTables::new()));
    }
    let groups_toml = event_groups(hooks, event)?;
    let mut new = handler_table(hook)?;
    match found {
        Some((group, handler, _)) => {
            let handlers = group_handlers(groups_toml.get_mut(group).ok_or("hook group moved")?)?;
            let existing = handlers.get_mut(handler).ok_or("hook moved")?;
            new.set_position(existing.position());
            *new.decor_mut() = existing.decor().clone();
            *existing = new;
            expected_groups(&mut expected, event)?[group]["hooks"][handler] = hook.clone();
        }
        None => {
            new.set_position(Some(next + 1));
            new.decor_mut().set_prefix("");
            let mut handlers = ArrayOfTables::new();
            handlers.push(new);
            let mut group = Table::new();
            group.set_position(Some(next));
            group.insert("hooks", Item::ArrayOfTables(handlers));
            groups_toml.push(group);
            expected_groups(&mut expected, event)?.push(serde_json::json!({"hooks": [hook]}));
        }
    }
    finish(text, &doc, &expected)
}

/// `text` without the hooks that carry `marker` in `[[hooks.<event>]]`. A group left with no
/// hook goes, and so does the event's array when that leaves it empty.
pub fn remove_hook(text: &str, event: &str, marker: &str) -> Result<String, String> {
    let mut text = text.to_owned();
    while let Some((group, handler, group_value)) = find_hook(&text, event, marker)? {
        let mut doc = parse(&text)?;
        let mut expected = value(&text)?;
        let hooks = hooks_table(&mut doc)?;
        let groups_toml = event_groups(hooks, event)?;
        let group_toml = groups_toml.get_mut(group).ok_or("hook group moved")?;
        let handler_prefix = group_handlers(group_toml)?
            .get(handler)
            .and_then(|table| raw(table.decor().prefix()))
            .unwrap_or_default();
        // A comment on the group or before the handler makes the group the user's.
        let commented = decor_comment(group_toml.decor()) || handler_prefix.contains('#');
        let only = super::hooks::owned_group(&group_value) && !commented;
        let groups_value = expected_groups(&mut expected, event)?;
        if only {
            groups_toml.remove(group);
            groups_value.remove(group);
        } else {
            let group_toml = groups_toml.get_mut(group).ok_or("hook group moved")?;
            group_handlers(group_toml)?.remove(handler);
            if handler_prefix.contains('#') {
                // The comment lines before the handler's header stay, after the group's header.
                let suffix = raw(group_toml.decor().suffix()).unwrap_or_default();
                let kept = format!(
                    "{suffix}\n{}",
                    handler_prefix.trim_end_matches(['\n', '\r'])
                );
                group_toml.decor_mut().set_suffix(kept);
            }
            // An empty array of tables isn't written, so the group then has no `hooks`.
            let emptied = group_handlers(group_toml)?.is_empty();
            if emptied {
                group_toml.remove("hooks");
            }
            if let Some(fields) = groups_value[group].as_object_mut() {
                if emptied {
                    fields.remove("hooks");
                } else if let Some(Value::Array(handlers)) = fields.get_mut("hooks") {
                    handlers.remove(handler);
                }
            }
        }
        if groups_toml.is_empty() {
            hooks.remove(event);
            if let Some(hooks) = expected.get_mut("hooks").and_then(Value::as_object_mut) {
                hooks.remove(event);
            }
        }
        text = finish(&text, &doc, &expected)?;
    }
    Ok(text)
}
