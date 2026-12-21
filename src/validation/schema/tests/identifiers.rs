use super::{SchemaName, Value};
use std::collections::HashSet;

#[test]
fn bundled_schemas_have_unique_canonical_ids_and_local_references() {
    let mut ids = HashSet::new();
    for &name in SchemaName::ALL {
        let schema: Value = serde_json::from_str(name.source()).unwrap();
        let id = format!(
            "https://eval-magic.dev/schema/{}.schema.json",
            name.as_str()
        );
        assert_eq!(schema["$id"], id);
        assert!(ids.insert(id.clone()), "duplicate schema ID {id}");
        check_references(&schema, &schema);
    }
}

fn check_references(root: &Value, value: &Value) {
    match value {
        Value::Object(fields) => {
            if let Some(reference) = fields.get("$ref") {
                let target = reference
                    .as_str()
                    .and_then(|s| s.strip_prefix('#'))
                    .and_then(|pointer| root.pointer(pointer));
                assert!(
                    target.is_some(),
                    "{} cannot resolve {reference} locally",
                    root["$id"]
                );
            }
            for child in fields.values() {
                check_references(root, child);
            }
        }
        Value::Array(items) => {
            for item in items {
                check_references(root, item);
            }
        }
        _ => {}
    }
}
