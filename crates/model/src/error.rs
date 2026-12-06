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
    /// Another process is repairing the database: it opens in a moment, as it is.
    #[error("{}", REPAIRING)]
    Repairing,
    /// Profiles of `kind` have no provider here: their plugin is not installed, or not on.
    #[error("no provider here for {kind}")]
    NoProvider { kind: String },
    /// A smart playlist definition that does not read: where in its JSON (`match.rules[0].value`), and what.
    #[error("smart playlist {path}: {problem}")]
    Smart { path: String, problem: SmartProblem },
}

/// What SQLite is told while another process repairs the database file (nori-db's repair), and what
/// [`CoreError::Repairing`] says.
pub const REPAIRING: &str = "another process repairs the database";

/// Why a profile did not open, as far as the core can name it: a client words each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unopened {
    /// Its rows can't be read.
    Storage,
    /// Another process is repairing the database.
    Repairing,
    /// Its kind's provider (a plugin) is not here.
    NoProvider,
    /// Anything else: what was said is all there is.
    Other,
}

impl CoreError {
    /// Why a profile whose open failed with this did not open.
    pub fn unopened(&self) -> Unopened {
        match self {
            CoreError::Db { .. } => Unopened::Storage,
            CoreError::Repairing => Unopened::Repairing,
            CoreError::NoProvider { .. } => Unopened::NoProvider,
            CoreError::Api { .. } | CoreError::Parse { .. } | CoreError::Smart { .. } => Unopened::Other,
        }
    }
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
    /// A refresh delay that is not like "12h" or "1d12h".
    NotDuration,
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
            Self::NotDuration => "expected a duration",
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
        match &e {
            rusqlite::Error::SqliteFailure(_, Some(said)) if said == REPAIRING => CoreError::Repairing,
            _ => CoreError::Db { reason: sqlite_reason(&e) },
        }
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

    /// Why an open failed, as a client words it: a database that can't be read, one another process is
    /// repairing (only by what the repair tells SQLite), a provider that isn't here, and the rest.
    #[test]
    fn an_open_failure_names_its_kind() {
        let sqlite = |code, said: &str| CoreError::from(rusqlite::Error::SqliteFailure(ffi::Error::new(code), Some(said.into())));
        let cases = [
            (sqlite(ffi::SQLITE_IOERR, "disk I/O error"), Unopened::Storage),
            (sqlite(ffi::SQLITE_BUSY, REPAIRING), Unopened::Repairing),
            (sqlite(ffi::SQLITE_BUSY, "database is locked"), Unopened::Storage),
            (CoreError::NoProvider { kind: "fm.nori.missing".into() }, Unopened::NoProvider),
            (CoreError::Api { code: 40, reason: "wrong password".into() }, Unopened::Other),
        ];
        for (e, kind) in cases {
            assert_eq!(e.unopened(), kind, "{e}");
        }
    }

    #[test]
    fn smart_error_names_the_problem_and_location() {
        let e = CoreError::Smart { path: "match.rules[0].op".into(), problem: SmartProblem::WrongOperator };
        assert_eq!(e.to_string(), "smart playlist match.rules[0].op: the operator is invalid for this field");
    }
}
