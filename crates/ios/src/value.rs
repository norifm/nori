//! Swift builds requests and reads answers through the same fields. Rust owns each tree.
//! Borrowed answers expire when a page callback returns or a synchronous result is released.

use std::ffi::c_void;

use serde_json::Value;

#[repr(C)]
pub struct Text {
    bytes: *const u8,
    len: usize,
}

impl From<&str> for Text {
    fn from(s: &str) -> Self {
        Self {
            bytes: s.as_ptr(),
            len: s.len(),
        }
    }
}

#[repr(C)]
pub struct Children {
    node: *const Value,
    count: usize,
}

/// Matches NoriField's tag and union in nori_ios.h. Only the tag's member is initialized.
#[repr(C, i32)]
pub enum Field {
    Null,
    Bool(bool),
    Signed(i64),
    Unsigned(u64),
    Real(f64),
    String(Text),
    Array(Children),
    #[cfg_attr(not(test), allow(dead_code))] // Swift reads the object's node and count.
    Object(Children),
}

impl From<&Value> for Field {
    fn from(node: &Value) -> Self {
        match node {
            Value::Null => Self::Null,
            Value::Bool(b) => Self::Bool(*b),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Self::Signed(i)
                } else if let Some(u) = n.as_u64() {
                    Self::Unsigned(u)
                } else {
                    Self::Real(n.as_f64().expect("finite number"))
                }
            }
            Value::String(s) => Self::String(s.as_str().into()),
            Value::Array(a) => Self::Array(Children {
                node,
                count: a.len(),
            }),
            Value::Object(o) => Self::Object(Children {
                node,
                count: o.len(),
            }),
        }
    }
}

// Only the root crosses back as an owned pointer. Option<Box<_>> accepts NULL,
// moves strings into the request and frees the tree even on an early return.
pub(crate) type Input = Option<Box<Value>>;

pub(crate) fn read<T: serde::de::DeserializeOwned>(input: Input) -> serde_json::Result<T> {
    serde_json::from_value(*input.unwrap_or_default())
}

impl Text {
    unsafe fn copy(self) -> Option<String> {
        if self.len == 0 {
            return Some(String::new());
        }
        if self.bytes.is_null() {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(self.bytes, self.len) };
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    }
}

/// Start a request or insert one field. Swift fills a child before adding its siblings.
///
/// # Safety
/// `parent` is NULL for an owned root, otherwise an exclusive pointer into the
/// input. A child expires when its parent is changed. Text is readable for its
/// length. The tag must match the initialized member of the union.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_input(parent: *mut Value, key: Text, field: Field) -> *mut Value {
    nori_core::door::door(|| {
        let value = match field {
            Field::Null => Value::Null,
            Field::Bool(b) => b.into(),
            Field::Signed(i) => i.into(),
            Field::Unsigned(u) => u.into(),
            Field::Real(f) if f.is_finite() => f.into(),
            Field::Real(_) => return std::ptr::null_mut(),
            Field::String(s) => match unsafe { s.copy() } {
                Some(text) => Value::String(text),
                None => return std::ptr::null_mut(),
            },
            Field::Array(a) => Value::Array(Vec::with_capacity(a.count)),
            Field::Object(_) => Value::Object(Default::default()),
        };
        match unsafe { parent.as_mut() } {
            None => owned(value),
            Some(Value::Array(a)) => {
                a.push(value);
                a.last_mut().unwrap()
            }
            Some(Value::Object(o)) => match unsafe { key.copy() } {
                Some(key) => o.entry(key).or_insert(value),
                None => std::ptr::null_mut(),
            },
            _ => std::ptr::null_mut(),
        }
    })
}

/// Move the payload into the envelope. Serializing it into a new tree would copy every row.
pub(crate) fn success(value: Value) -> Value {
    let mut answer = serde_json::json!({});
    answer["value"] = value;
    answer
}

pub(crate) fn owned(value: Value) -> *mut Value {
    Box::into_raw(Box::new(value))
}

/// # Safety
/// A live result of [`owned`], freed once, or NULL. Never a page or a child.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_value_free(value: *mut Value) {
    nori_core::door::door(|| {
        if !value.is_null() {
            drop(unsafe { Box::from_raw(value) });
        }
    })
}

/// # Safety
/// `value` is borrowed from a live answer. All views expire with it.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_value(value: *const Value) -> Field {
    nori_core::door::door_or(Field::Null, || {
        unsafe { value.as_ref() }.map_or(Field::Null, Field::from)
    })
}

type Visit = unsafe extern "C" fn(*mut c_void, Text, Field) -> bool;

/// Visit immediate children in order, stopping on failure. Array entries have no key.
///
/// # Safety
/// `node` is borrowed from a live answer. `visit` and `context` stay valid for this call.
/// The visitor must not modify or free the answer.
#[no_mangle]
pub unsafe extern "C" fn nori_ios_children(
    node: *const Value,
    context: *mut c_void,
    visit: Visit,
) -> bool {
    nori_core::door::door(|| {
        let give = |key: &str, value: &Value| unsafe { visit(context, key.into(), value.into()) };
        match unsafe { node.as_ref() } {
            Some(Value::Array(a)) => a.iter().all(|v| give("", v)),
            Some(Value::Object(o)) => o.iter().all(|(k, v)| give(k, v)),
            _ => false,
        }
    })
}

#[cfg(test)]
pub(crate) use tests::{copy, take};

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) unsafe fn take(value: *mut Value) -> Value {
        let answer = unsafe { copy(value) };
        unsafe { nori_ios_value_free(value) };
        answer
    }

    /// Read through the same borrowed views as the app, including in session and phone tests.
    pub(crate) unsafe fn copy(value: *const Value) -> Value {
        fn text(s: Text) -> String {
            String::from_utf8(unsafe { std::slice::from_raw_parts(s.bytes, s.len) }.to_vec()).unwrap()
        }

        unsafe extern "C" fn add(out: *mut c_void, key: Text, field: Field) -> bool {
            let out = unsafe { &mut *out.cast::<Value>() };
            match out {
                Value::Array(a) => a.push(read(field)),
                Value::Object(o) => {
                    o.insert(text(key), read(field));
                }
                _ => return false,
            }
            true
        }

        fn children(c: Children, mut out: Value) -> Value {
            let context = std::ptr::from_mut(&mut out).cast();
            assert!(unsafe { nori_ios_children(c.node, context, add) });
            assert_eq!(
                out.as_array()
                    .map(Vec::len)
                    .or_else(|| out.as_object().map(|o| o.len())),
                Some(c.count)
            );
            out
        }

        fn read(field: Field) -> Value {
            match field {
                Field::Null => Value::Null,
                Field::Bool(b) => b.into(),
                Field::Signed(i) => i.into(),
                Field::Unsigned(u) => u.into(),
                Field::Real(f) => f.into(),
                Field::String(s) => text(s).into(),
                Field::Array(a) => children(a, Value::Array(Vec::new())),
                Field::Object(o) => children(o, Value::Object(Default::default())),
            }
        }

        read(unsafe { nori_ios_value(value) })
    }

    #[test]
    fn views_preserve_types_nulls_and_the_full_list_handle() {
        let page = serde_json::json!({
            "list": u64::MAX, "signed": i64::MIN, "index": 9007199254740993_u64,
            "empty": [], "head": {}, "": null, "key\0": "é\0音",
            "sections": [{ "items": [false, true, 0, 1, 0.125, null, ""] }],
        });
        let answer = owned(page.clone());
        assert_eq!(unsafe { take(answer) }, page);
        unsafe { nori_ios_value_free(std::ptr::null_mut()) };
    }

    #[test]
    fn inputs_copy_text_and_keep_number_types_across_nested_siblings() {
        let empty = || Children { node: std::ptr::null(), count: 0 };
        let add = |parent, key: &str, field| {
            let node = unsafe { nori_ios_input(parent, key.into(), field) };
            assert!(!node.is_null());
            node
        };
        let root = add(std::ptr::null_mut(), "", Field::Object(empty()));
        let list = add(root, "rules", Field::Array(empty()));
        let rule = add(list, "", Field::Object(empty()));
        let mut name = String::from("音\0é");
        add(rule, "name\0", Field::String(name.as_str().into()));
        name.clear();
        add(list, "", Field::Bool(false));
        add(list, "", Field::Null);
        add(root, "list", Field::Unsigned(u64::MAX));
        add(root, "since", Field::Signed(i64::MIN));
        add(root, "level", Field::Real(0.25));
        assert!(unsafe { nori_ios_input(root, "bad".into(), Field::Real(f64::NAN)) }.is_null());
        let expected = serde_json::json!({
            "rules": [{"name\0": "音\0é"}, false, null], "list": u64::MAX, "since": i64::MIN, "level": 0.25
        });
        assert_eq!(unsafe { take(root) }, expected);
    }
}
