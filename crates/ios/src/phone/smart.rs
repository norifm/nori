//! The smart playlist editor over the core's draft (`nori_library::smart::draft`).

use nori_core::smart::{builtin, draft, SmartSave};
use serde_json::{json, Value};

use super::{open, Answer, Failed};

pub(super) fn schema() -> Value {
    let s = draft::smart_edit_schema();
    json!({ "texts": s.texts, "numbers": s.numbers, "dates": s.dates, "flags": s.flags, "flagOps": s.flag_ops, "sorts": s.sorts, "ops": s.ops })
}

fn db(e: nori_core::CoreError) -> Failed {
    Failed::Net(nori_core::transport::NetError::Db { reason: e.to_string() })
}

pub(super) fn open_draft(id: &str) -> Answer {
    let edit = match draft::starting_edit(id) {
        Some(copy) => copy,
        None => match open(|s| s.core.smart_edit(id.to_owned()))?.map_err(db)? {
            Some(edit) => edit,
            None => return Ok(Value::Null),
        },
    };
    let mut fields = json!(edit);
    fields["builtin"] = json!(builtin(id).map(|b| b as u8));
    Ok(fields)
}

pub(super) fn save(edit: draft::SmartEdit) -> Answer {
    let save = SmartSave::prepare(edit).map_err(|error| match error {
        nori_core::CoreError::Smart { problem, .. } => Failed::Refused(format!("Smart{problem:?}"), None),
        e => db(e),
    })?;
    Ok(Value::String(open(|s| save.store(&s.core))?.map_err(db)?))
}

pub(super) fn delete(id: String) -> Answer {
    open(|s| s.core.smart_delete(id))?.map_err(db)?;
    Ok(Value::Null)
}
