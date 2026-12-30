//! The accounts that read private images, for the API.

use std::sync::Arc;

use hostrix_container::registries::{Accounts, Login};
use hostrix_contracts::prelude::HostrixResult;
use hostrix_core::secret::Secret;

#[derive(Debug)]
struct Kept(Accounts);

/// Those of `deployer`, when it has a container engine.
pub fn accounts(
    deployer: &hostrix_deploy::Deployer,
) -> Option<Arc<dyn hostrix_api::registries::Accounts>> {
    let (kept, engine) = (deployer.registries.clone()?, deployer.engine.clone()?);
    Some(Arc::new(Kept(Accounts { kept, engine })))
}

#[async_trait::async_trait]
impl hostrix_api::registries::Accounts for Kept {
    fn known(&self) -> Vec<(String, String)> {
        self.0.kept.known()
    }

    async fn keep(
        &self,
        image: &str,
        user: &str,
        token: &Secret<String>,
    ) -> HostrixResult<(String, bool)> {
        self.0.keep(image, Login::new(user, token)?).await
    }

    async fn look(&self, image: &str, given: bool) -> HostrixResult<()> {
        self.0.look(image, given).await
    }

    fn forget(&self, registry: &str) -> HostrixResult<bool> {
        self.0.kept.keep(registry, None)
    }
}
