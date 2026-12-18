//! The tables of the records service, read from `docs/contracts/records-schema-fields.json`.

use serde_json::Value;

use super::wire::Table;

/// The file that lists the tables of the records service.
const TABLES_PATH: &str = "docs/contracts/records-schema-fields.json";

/// The tables of the tree whose files are `files`, with the file text given by `read` (none if the tree has no such file).
pub(super) fn tables_in(files: &[String], read: &impl Fn(&str) -> Result<String, String>) -> Result<Vec<Table>, String> {
    if files.iter().any(|rel| rel == TABLES_PATH) {
        Ok(tables_of(&read(TABLES_PATH)?))
    } else {
        Ok(Vec::new())
    }
}

/// The tables (`tables[].name` with `tables[].fields`) in the order of name. Text that is not JSON gives none. An element of another shape is skipped.
fn tables_of(text: &str) -> Vec<Table> {
    let Ok(document) = serde_json::from_str::<Value>(text) else { return Vec::new() };
    let mut tables: Vec<Table> = document.get("tables").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default().iter().filter_map(table_of).collect();
    tables.sort_by(|a, b| a.name.cmp(&b.name));
    tables
}

/// The table an element of `tables` is (None if its `name` is not a string or its `fields` are not all strings).
fn table_of(entry: &Value) -> Option<Table> {
    let name = entry.get("name")?.as_str()?.to_string();
    let columns = entry.get("fields")?.as_array()?.iter().map(|column| column.as_str().map(str::to_string)).collect::<Option<Vec<String>>>()?;
    Some(Table { name, columns })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_come_in_name_order_with_columns_as_written_and_odd_elements_are_skipped() {
        let text = r#"{"tables": [{"name": "zeta", "fields": ["id", "b", "a"]}, {"name": "alpha", "fields": ["k"]}, {"name": 3}, {"name": "bad", "fields": [1]}], "streams": []}"#;
        let shown: Vec<(String, Vec<String>)> = tables_of(text).into_iter().map(|t| (t.name, t.columns)).collect();
        assert_eq!(shown, vec![("alpha".to_string(), vec!["k".to_string()]), ("zeta".to_string(), vec!["id".to_string(), "b".to_string(), "a".to_string()])]);
        assert!(tables_of("not json").is_empty());
    }

    #[test]
    fn only_the_records_schema_file_is_read() {
        let read = |rel: &str| if rel == TABLES_PATH { Ok(r#"{"tables": [{"name": "t", "fields": []}]}"#.to_string()) } else { Err(format!("read {}", rel)) };
        let files = vec!["docs/contracts/other.json".to_string(), TABLES_PATH.to_string()];
        assert_eq!(tables_in(&files, &read).unwrap().len(), 1);
        assert!(tables_in(&files[..1], &read).unwrap().is_empty());
    }
}
