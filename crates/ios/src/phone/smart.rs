//! The smart playlist editor over the core's flat draft (`nori_library::smart::draft`).

use nori_core::smart::draft::{smart_edit_open, smart_edit_prepare, smart_edit_schema, SmartEdit, SmartEditRule};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{open, Answer, Failed};

/// A draft as the app sends it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Draft {
    id: String,
    name: String,
    all: bool,
    rules: Vec<DraftRule>,
    sort: String,
    descending: bool,
    limit: i32,
}

#[derive(Debug, Deserialize)]
struct DraftRule {
    field: String,
    op: String,
    value: String,
}

pub(super) fn schema() -> Value {
    let s = smart_edit_schema();
    json!({ "texts": s.texts, "numbers": s.numbers, "dates": s.dates, "flags": s.flags, "flagOps": s.flag_ops, "sorts": s.sorts, "ops": s.ops })
}

fn db(e: nori_core::CoreError) -> Failed {
    Failed::Net(nori_core::transport::NetError::Db { reason: e.to_string() })
}

pub(super) fn open_draft(id: &str) -> Answer {
    // A ready made one opens as a copy, with no id of its own.
    let made = nori_core::smart::smart_defaults().into_iter().find(|p| p.id == id);
    let builtin = made.as_ref().and_then(|p| p.builtin).map(|b| b as u8);
    let saved = match id.is_empty() || made.is_some() {
        true => made,
        false => {
            let list = open(|s| s.core.smart_list())?.map_err(db)?;
            Some(list.into_iter().find(|p| p.id == id).ok_or_else(|| Failed::Refused("gone".into(), None))?)
        }
    };
    let e = smart_edit_open(saved);
    // A definition with groups within groups is not one the form can show: it opens as a new one.
    if builtin.is_none() && e.id != id {
        return Ok(Value::Null);
    }
    let rules: Vec<Value> = e.rules.iter().map(|r| json!({ "field": r.field, "op": r.op, "value": r.value })).collect();
    Ok(json!({ "id": e.id, "builtin": builtin, "name": e.name, "all": e.all, "rules": rules, "sort": e.sort_field, "descending": e.descending, "limit": e.limit }))
}

pub(super) fn save(d: Draft) -> Answer {
    let rules = d.rules.into_iter().map(|r| SmartEditRule { field: r.field, op: r.op, value: r.value }).collect();
    let ready = smart_edit_prepare(SmartEdit { id: d.id, name: d.name, all: d.all, rules, sort_field: d.sort, descending: d.descending, limit: d.limit });
    if let Some(problem) = ready.error {
        return Err(Failed::Refused(format!("Smart{problem:?}"), None));
    }
    let id = open(|s| s.core.smart_save(ready.id, ready.name, ready.json))?.map_err(db)?;
    Ok(json!(id))
}

pub(super) fn delete(id: String) -> Answer {
    open(|s| s.core.smart_delete(id))?.map_err(db)?;
    Ok(Value::Null)
}
