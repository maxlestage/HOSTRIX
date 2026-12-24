//! Memoire (nuage) columns for the enums of the contracts: a
//! [`Stack`](crate::model::Stack) is stored as its name. Enabled by the `db`
//! feature.

use memoire_orm::{ColumnType, Error, FromValue, IntoValue, SqlType, ToValue, Value};

use crate::execution::{ExecutionState, Source};
use crate::installation::InstallationState;
use crate::model::{ExecutionMode, InstanceState, Stack};

/// Enums stored as the name they have in JSON (`"rust"`, `"native"`…).
macro_rules! name_columns {
    ($($ty:ty),* $(,)?) => {$(
        impl SqlType for $ty {
            type Base = $ty;
            const KIND: ColumnType = ColumnType::Text;
        }

        impl ToValue for $ty {
            fn to_value(&self) -> Value {
                match serde_json::to_value(self) {
                    Ok(serde_json::Value::String(name)) => Value::Text(name),
                    _ => Value::Null,
                }
            }
        }

        impl IntoValue for $ty {
            fn into_value(self) -> Value {
                self.to_value()
            }
        }

        impl FromValue for $ty {
            fn from_value(value: Value) -> memoire_orm::Result<Self> {
                match value {
                    Value::Text(name) => serde_json::from_value(serde_json::Value::String(name.clone()))
                        .map_err(|_| Error::Conversion(format!(
                            "`{name}` is not a {}", stringify!($ty)
                        ))),
                    other => Err(Error::Conversion(format!(
                        "a {} is stored as text, not {other:?}", stringify!($ty)
                    ))),
                }
            }
        }
    )*};
}

name_columns!(
    Stack,
    ExecutionMode,
    InstanceState,
    ExecutionState,
    Source,
    InstallationState,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_round_trip() {
        assert_eq!(Stack::Dotnet.to_value(), Value::Text("dotnet".into()));
        assert_eq!(
            Stack::from_value(Value::Text("rust".into())).unwrap(),
            Stack::Rust
        );
        assert!(Stack::from_value(Value::Text("cobol".into())).is_err());
        assert!(ExecutionMode::from_value(Value::I64(1)).is_err());
    }
}
