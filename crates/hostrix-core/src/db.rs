//! Memoire (nuage) columns for the identifiers of the Core: an
//! [`AppId`](crate::id::AppId) is stored as a UUID. Enabled by the `db` feature.

use memoire_orm::{ColumnType, FromValue, IntoValue, SqlType, ToValue, Value};

use crate::id::*;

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
    DeviceId,
    OrganizationId,
    ExecutionId,
    InstallationId,
    ProjectId,
    ApiTokenId,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_round_trip() {
        let id = AppId::new();
        assert_eq!(AppId::from_value(id.to_value()).unwrap(), id);
        assert_eq!(
            AppId::from_value(Value::Text(id.as_uuid().to_string())).unwrap(),
            id
        );
    }
}
