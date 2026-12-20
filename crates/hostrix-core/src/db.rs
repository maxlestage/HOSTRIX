//! Memoire (nuage) columns for the identifiers and enums of the Core: an
//! [`AppId`](crate::id::AppId) is stored as a UUID, a [`Stack`](crate::model::Stack)
//! as its name. Enabled by the `db` feature.

use memoire_orm::{ColumnType, Error, FromValue, IntoValue, SqlType, ToValue, Value};

use crate::id::*;
use crate::model::{ExecutionMode, InstanceState, Stack};

macro_rules! uuid_columns {
    ($($id:ty),* $(,)?) => {$(
        impl SqlType for $id {
            type Base = $id;
            const KIND: ColumnType = ColumnType::Uuid;
        }

        impl ToValue for $id {
            fn to_value(&self) -> Value {
                Value::Uuid(*self.as_uuid())
            }
        }

        impl IntoValue for $id {
            fn into_value(self) -> Value {
                Value::Uuid(*self.as_uuid())
            }
        }

        impl FromValue for $id {
            fn from_value(value: Value) -> memoire_orm::Result<Self> {
                uuid::Uuid::from_value(value).map(<$id>::from_uuid)
            }
        }
    )*};
}

uuid_columns!(
    AppId,
    EnvironmentId,
    DeploymentId,
    BuildId,
    ReleaseId,
    InstanceId,
    TaskId,
    EventId,
    UserId,
    DomainId,
    SnapshotId,
    SecretId,
    SessionId,
    ApiTokenId,
);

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

name_columns!(Stack, ExecutionMode, InstanceState);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_and_enums_round_trip() {
        let id = AppId::new();
        assert_eq!(AppId::from_value(id.to_value()).unwrap(), id);
        assert_eq!(
            AppId::from_value(Value::Text(id.as_uuid().to_string())).unwrap(),
            id
        );
        assert_eq!(Stack::Dotnet.to_value(), Value::Text("dotnet".into()));
        assert_eq!(
            Stack::from_value(Value::Text("rust".into())).unwrap(),
            Stack::Rust
        );
        assert!(Stack::from_value(Value::Text("cobol".into())).is_err());
        assert!(ExecutionMode::from_value(Value::I64(1)).is_err());
    }
}
