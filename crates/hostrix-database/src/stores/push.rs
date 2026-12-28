//! The devices that show notifications to people.

use hostrix_contracts::prelude::*;
use memoire_orm::prelude::*;

use super::Stores;
use crate::db_error;
use crate::models::PushDevice;

/// How many devices of one person are told what happens.
pub const PUSH_DEVICES: usize = 20;

/// The devices that show notifications.
#[derive(Debug, Clone, Copy)]
pub struct PushStore<'a>(pub(super) &'a Stores);

impl PushStore<'_> {
    /// Every device, those of the same person together.
    pub async fn all(&self) -> HostrixResult<Vec<PushDevice>> {
        PushDevice::query()
            .order_by(PushDevice::USER.asc())
            .order_by(PushDevice::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// The devices of `user`, the first turned on first.
    pub async fn of_user(&self, user: UserId) -> HostrixResult<Vec<PushDevice>> {
        PushDevice::query()
            .filter(PushDevice::USER.eq(user))
            .order_by(PushDevice::ID.asc())
            .all(self.0.db())
            .await
            .map_err(db_error)
    }

    /// Keeps `device`: the one at this address is replaced, whoever had it.
    pub async fn put(&self, mut device: PushDevice) -> HostrixResult<PushDevice> {
        let known = PushDevice::query()
            .filter(PushDevice::ENDPOINT_HASH.eq(device.endpoint_hash.clone()))
            .first(self.0.db())
            .await
            .map_err(db_error)?;
        if let Some(known) = known {
            device.id = known.id;
            // A device that changes hands begins anew.
            if known.user == device.user {
                device.created_at = known.created_at;
                device.sent_at = known.sent_at;
            }
            device.update(self.0.db()).await.map_err(db_error)?;
            return Ok(device);
        }
        if self.of_user(device.user).await?.len() >= PUSH_DEVICES {
            return Err(HostrixError::LimitExceeded(format!(
                "{PUSH_DEVICES} devices show your notifications already: remove one"
            )));
        }
        device.id = 0;
        device.insert(self.0.db()).await.map_err(db_error)?;
        Ok(device)
    }

    /// Writes down how the last message to the device `id` went: taken, or
    /// why not. One forgotten meanwhile stays so.
    pub async fn sent(&self, id: i64, trouble: Option<String>) -> HostrixResult<()> {
        let device = PushDevice::find(self.0.db(), id).await.map_err(db_error)?;
        let Some(mut device) = device else {
            return Ok(());
        };
        if trouble.is_none() {
            device.sent_at = Some(self.0.now());
        }
        device.trouble = trouble;
        device.update(self.0.db()).await.map_err(db_error)?;
        Ok(())
    }

    /// Forgets the device `id`; whether it was there.
    pub async fn forget(&self, id: i64) -> HostrixResult<bool> {
        let gone = PushDevice::delete_many()
            .filter(PushDevice::ID.eq(id))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(gone > 0)
    }

    /// `session` was ended: its device is told nothing more.
    pub(super) async fn session_ended(&self, session: SessionId) -> HostrixResult<()> {
        PushDevice::delete_many()
            .filter(PushDevice::SESSION.eq(session))
            .execute(self.0.db())
            .await
            .map_err(db_error)?;
        Ok(())
    }

    /// Every session of `user` but `keep` was ended.
    pub(super) async fn sessions_ended(
        &self,
        user: UserId,
        keep: Option<SessionId>,
    ) -> HostrixResult<()> {
        for device in self.of_user(user).await? {
            if Some(device.session) != keep {
                self.forget(device.id).await?;
            }
        }
        Ok(())
    }
}
