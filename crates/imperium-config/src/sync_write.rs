//! Writes one entry of a syncable unit (`crate::SYNC_UNITS`) into the user's `config.toml`:
//! an import, an accepted proposal, or its undo.

use std::path::Path;

use serde_json::{Map, Value as Json};
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value};

use crate::registry::edit_user_file;
use crate::{Paths, SetError, set_user_setting};

/// The id of one permission rule: its tool and pattern, as one string.
pub fn sync_rule_id(tool: &str, pattern: &str) -> String {
    Json::from(vec![tool, pattern]).to_string()
}

/// The id of a row of the list unit `unit`.
pub fn sync_row_id(unit: &str, row: &Json) -> Option<String> {
    let text = |key: &str| row.get(key).and_then(Json::as_str);
    if unit == "permissions.rules" {
        Some(sync_rule_id(
            text("tool")?,
            text("pattern").unwrap_or_default(),
        ))
    } else {
        text("id").map(str::to_string)
    }
}

/// Makes the entry `id` of `unit` in the user file exactly `value`, or removes it with `None`.
/// Other entries, and the rest of the file, stay.
pub fn write_sync_entry(
    paths: &Paths,
    unit: &str,
    id: &str,
    value: Option<&Json>,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<(), SetError> {
    match unit {
        "models.catalog" | "budgets.limits" | "permissions.rules" | "endpoints"
        | "permissions.allow" | "permissions.ask" | "permissions.deny" => {
            edit_user_file(paths, env, |document| edit_entry(document, unit, id, value))?;
        }
        key => {
            set_user_setting(paths, key, value.unwrap_or(&Json::Null), env)?;
        }
    }
    Ok(())
}

fn edit_entry(
    document: &mut DocumentMut,
    unit: &str,
    id: &str,
    value: Option<&Json>,
) -> Result<(), String> {
    let (parent, leaf) = match unit.split_once('.') {
        Some((parent, leaf)) => (parent, Some(leaf)),
        None => (unit, None),
    };
    if document.get(parent).is_none() {
        if value.is_none() {
            return Ok(());
        }
        let mut table = Table::new();
        table.set_implicit(true);
        document.insert(parent, Item::Table(table));
    }
    let table = document
        .get_mut(parent)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| format!("{parent} is not a table"))?;
    let Some(leaf) = leaf else {
        return edit_named(table, id, value);
    };
    if table.get(leaf).is_none() {
        if value.is_none() {
            return Ok(());
        }
        let item = if value.is_some_and(Json::is_object) {
            Item::ArrayOfTables(ArrayOfTables::new())
        } else {
            Item::Value(Value::Array(Array::new()))
        };
        table.insert(leaf, item);
    }
    match table.get_mut(leaf) {
        Some(Item::ArrayOfTables(rows)) => {
            let at = rows
                .iter()
                .position(|row| sync_row_id(unit, &row_json(row)).as_deref() == Some(id));
            match (at, value.and_then(Json::as_object)) {
                (Some(at), Some(new)) => {
                    if let Some(row) = rows.get_mut(at) {
                        replace(row, new);
                    }
                }
                (None, Some(new)) => {
                    let mut row = Table::new();
                    replace(&mut row, new);
                    rows.push(row);
                }
                (Some(at), None) => {
                    rows.remove(at);
                }
                (None, None) => {}
            }
        }
        Some(Item::Value(Value::Array(list))) => {
            let at = list.iter().position(|item| match item {
                Value::String(text) => text.value() == id,
                Value::InlineTable(row) => sync_row_id(unit, &row_json(row)).as_deref() == Some(id),
                _ => false,
            });
            let new = value.and_then(edit_value);
            match (at, new) {
                (Some(at), Some(new)) => {
                    list.replace(at, new);
                }
                (None, Some(new)) => list.push(new),
                (Some(at), None) => {
                    list.remove(at);
                }
                (None, None) => {}
            }
        }
        _ => return Err(format!("{unit} is not a list")),
    }
    Ok(())
}

/// One entry of a table keyed by name, such as `endpoints.<id>`.
fn edit_named(table: &mut dyn TableLike, id: &str, value: Option<&Json>) -> Result<(), String> {
    let Some(new) = value.and_then(Json::as_object) else {
        table.remove(id);
        return Ok(());
    };
    if table.get(id).is_none() {
        table.insert(id, Item::Table(Table::new()));
    }
    let row = table
        .get_mut(id)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| format!("{id} is not a table"))?;
    replace(row, new);
    Ok(())
}

/// Sets `row` to exactly `new`, leaving unchanged keys as written.
fn replace(row: &mut dyn TableLike, new: &Map<String, Json>) {
    let gone: Vec<String> = row
        .iter()
        .map(|(key, _)| key.to_string())
        .filter(|key| new.get(key).is_none_or(Json::is_null))
        .collect();
    for key in gone {
        row.remove(&key);
    }
    for (key, value) in new {
        let same = row.get(key).is_some_and(|item| item_json(item) == *value);
        if !same && let Some(value) = edit_value(value) {
            row.insert(key, Item::Value(value));
        }
    }
}

fn edit_value(value: &Json) -> Option<Value> {
    Some(match value {
        Json::Null => return None,
        Json::Bool(flag) => (*flag).into(),
        Json::Number(number) => match number.as_i64() {
            Some(whole) => whole.into(),
            None => number.as_f64()?.into(),
        },
        Json::String(text) => text.as_str().into(),
        Json::Array(items) => Value::Array(items.iter().filter_map(edit_value).collect()),
        Json::Object(map) => {
            let mut table = InlineTable::new();
            for (key, value) in map {
                if let Some(value) = edit_value(value) {
                    table.insert(key, value);
                }
            }
            Value::InlineTable(table)
        }
    })
}

fn row_json(row: &dyn TableLike) -> Json {
    Json::Object(
        row.iter()
            .map(|(key, item)| (key.to_string(), item_json(item)))
            .collect(),
    )
}

fn item_json(item: &Item) -> Json {
    match item {
        Item::Value(value) => value_json(value),
        Item::Table(table) => row_json(table),
        Item::ArrayOfTables(rows) => Json::Array(rows.iter().map(|row| row_json(row)).collect()),
        Item::None => Json::Null,
    }
}

fn value_json(value: &Value) -> Json {
    match value {
        Value::String(text) => Json::from(text.value().as_str()),
        Value::Integer(number) => Json::from(*number.value()),
        Value::Float(number) => Json::from(*number.value()),
        Value::Boolean(flag) => Json::from(*flag.value()),
        Value::Datetime(time) => Json::from(time.value().to_string()),
        Value::Array(items) => Json::Array(items.iter().map(value_json).collect()),
        Value::InlineTable(table) => row_json(table),
    }
}

/// The user's own `config.toml` as written, for the value an undo restores. Empty when there is
/// no file.
pub fn read_user_document(path: &Path) -> Result<String, std::io::Error> {
    match std::fs::read_to_string(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        read => read,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_catalog_row_is_replaced_in_place_and_keeps_its_other_fields() {
        let mut document: DocumentMut =
            "[[models.catalog]]\nid = \"a\"\nspec = \"s:one\"\nalias = \"x\"\ncard = \"c\"\n"
                .parse()
                .unwrap();
        let row = json!({"id": "a", "spec": "s:two", "alias": "x", "card": "c"});
        edit_entry(&mut document, "models.catalog", "a", Some(&row)).unwrap();
        let text = document.to_string();
        assert_eq!(text.matches("[[models.catalog]]").count(), 1);
        assert!(
            text.contains("s:two") && text.contains("alias = \"x\""),
            "{text}"
        );
        assert!(text.contains("card = \"c\""), "{text}");
        edit_entry(&mut document, "models.catalog", "a", None).unwrap();
        assert!(!document.to_string().contains("s:two"));
    }
}
