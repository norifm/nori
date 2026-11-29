//! The core's error.

// Exported with Display: uniffi's Kotlin exception has no message otherwise.
#[derive(Debug, thiserror::Error)]
#[cfg_attr(feature = "ffi", derive(uniffi::Error), uniffi::export(Display))]
pub enum CoreError {
    #[error("{reason}")]
    Api { code: i32, reason: String },
    #[error("invalid response: {reason}")]
    Parse { reason: String },
    #[error("database: {reason}")]
    Db { reason: String },
    /// A smart playlist definition that does not read: where in its JSON (`match.rules[0].value`), and what.
    #[error("smart playlist {path}: {problem}")]
    Smart { path: String, problem: SmartProblem },
}

/// What is wrong with a smart playlist definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SmartProblem {
    NotJson,
    NotObject,
    UnknownKey,
    /// Neither a rule `{field, op, value}` nor a group `{all, rules}`.
    NotRuleOrGroup,
    /// A single rule where a group belongs.
    SingleRule,
    TooDeep,
    NotFlag,
    NotList,
    NoField,
    UnknownField,
    NoOperator,
    /// An operator that is unknown or does not apply to the field.
    WrongOperator,
    NoValue,
    TakesNoValue,
    NotNumber,
    NotDate,
    NotText,
    DaysOutOfRange,
    Backwards,
    CannotSort,
    Negative,
}

impl std::fmt::Display for SmartProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotJson => "expected valid JSON",
            Self::NotObject => "expected an object",
            Self::UnknownKey => "unrecognized key",
            Self::NotRuleOrGroup => "expected a rule or a rule group",
            Self::SingleRule => "expected a rule group",
            Self::TooDeep => "too many nested rule groups",
            Self::NotFlag => "expected true or false",
            Self::NotList => "expected a list",
            Self::NoField => "the rule is missing a field",
            Self::UnknownField => "unrecognized field",
            Self::NoOperator => "the rule is missing an operator",
            Self::WrongOperator => "the operator is invalid for this field",
            Self::NoValue => "the rule is missing a value",
            Self::TakesNoValue => "the operator takes no value",
            Self::NotNumber => "expected a number",
            Self::NotDate => "expected a date",
            Self::NotText => "expected text",
            Self::DaysOutOfRange => "the number of days is out of range",
            Self::Backwards => "the range ends before it starts",
            Self::CannotSort => "this field cannot be used for sorting",
            Self::Negative => "expected a nonnegative number",
        })
    }
}

/// SQLite diagnostics without statements, bound values, or file names.
pub fn sqlite_reason(error: &rusqlite::Error) -> String {
    use rusqlite::ErrorCode::*;
    if let Some(sqlite) = error.sqlite_error() {
        let reason = match sqlite.code {
            DiskFull => "storage is full",
            ReadOnly => "the database is read-only",
            PermissionDenied | AuthorizationForStatementDenied => "database access denied",
            DatabaseBusy | DatabaseLocked => "the database is busy or locked",
            DatabaseCorrupt | NotADatabase => "the database file is corrupt or invalid",
            CannotOpen => "could not open the database file",
            SystemIoFailure => "database storage I/O failed",
            _ => return sqlite.to_string(),
        };
        return format!("{reason} (SQLite {})", sqlite.extended_code);
    }
    match error {
        rusqlite::Error::InvalidPath(_) => "invalid database path".into(),
        _ => error.to_string(),
    }
}

impl From<rusqlite::Error> for CoreError {
    fn from(e: rusqlite::Error) -> Self {
        CoreError::Db { reason: sqlite_reason(&e) }
    }
}

pub type Result<T> = std::result::Result<T, CoreError>;

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::ffi;

    #[test]
    fn sqlite_diagnostics_keep_the_code() {
        for (code, reason) in [
            (ffi::SQLITE_FULL, "storage is full"),
            (ffi::SQLITE_READONLY, "the database is read-only"),
            (ffi::SQLITE_PERM, "database access denied"),
            (ffi::SQLITE_LOCKED_SHAREDCACHE, "the database is busy or locked"),
            (ffi::SQLITE_CORRUPT, "the database file is corrupt or invalid"),
        ] {
            let e = rusqlite::Error::SqliteFailure(ffi::Error::new(code), Some("private values".into()));
            assert_eq!(CoreError::from(e).to_string(), format!("database: {reason} (SQLite {code})"));
        }
    }

    #[test]
    fn smart_error_names_the_problem_and_location() {
        let e = CoreError::Smart { path: "match.rules[0].op".into(), problem: SmartProblem::WrongOperator };
        assert_eq!(e.to_string(), "smart playlist match.rules[0].op: the operator is invalid for this field");
    }
}
