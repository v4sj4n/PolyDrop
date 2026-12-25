use std::sync::Arc;
use std::time::Duration;

use bluer::adv::Advertisement;
use bluer::UuidExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Phones announce themselves on the network only after hearing this beacon, and
/// they scan in short bursts. BlueZ's default is one beacon every 1.28 s.
const INTERVAL: (Duration, Duration) = (Duration::from_millis(100), Duration::from_millis(150));

/// The beacon Android sends when its share sheet opens. The salt and ID hash are
/// new for every search, so a phone does not take it for one it already handled.
fn service_data() -> Vec<u8> {
    let mut data = vec![0xfc, 0x12, 0x8e, 0x01, 0x42, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    data.extend(rand::random::<[u8; 9]>());
    data.push(0);
    data
}

const INNER_NAME: &str = "BleAdvertiser";

#[derive(Debug, Clone)]
pub struct BleAdvertiser {
    session: bluer::Session,
    adapter: Arc<bluer::Adapter>,
}

impl BleAdvertiser {
    pub async fn new() -> Result<Self, anyhow::Error> {
        let session = bluer::Session::new().await?;
        let adapter = session.default_adapter().await?;

        Ok(Self {
            session,
            adapter: Arc::new(adapter),
        })
    }

    pub async fn run(&self, ctk: CancellationToken) -> Result<(), anyhow::Error> {
        // Bluetooth being off is the user's choice. This used to power the
        // adapter on at every send, overriding it; now it waits to be turned
        // on instead.
        if !self.adapter.is_powered().await? {
            info!("{INNER_NAME}: Bluetooth is off; waiting for it to be turned on");
            tokio::select! {
                _ = ctk.cancelled() => return Ok(()),
                _ = crate::hdl::bluetooth_turned_on(&self.session) => {}
            }
        }

        info!(
            "{INNER_NAME}: advertising on Bluetooth adapter {} with address {}",
            self.adapter.name(),
            self.adapter.address().await?
        );

        let service_uuid = Uuid::from_u16(0xFE2C);
        let mut advertisement = self.get_advertisment(service_uuid, service_data());
        let handle = match self.adapter.advertise(advertisement.clone()).await {
            Ok(handle) => handle,
            Err(e) => {
                warn!("{INNER_NAME}: cannot advertise quickly, using the default interval: {e}");
                advertisement.min_interval = None;
                advertisement.max_interval = None;
                self.adapter.advertise(advertisement).await?
            }
        };
        ctk.cancelled().await;
        info!("{INNER_NAME}: tracker cancelled, returning");
        drop(handle);

        Ok(())
    }

    fn get_advertisment(&self, service_uuid: Uuid, adv_data: Vec<u8>) -> Advertisement {
        Advertisement {
            advertisement_type: bluer::adv::Type::Broadcast,
            service_data: [(service_uuid, adv_data)].into(),
            min_interval: Some(INTERVAL.0),
            max_interval: Some(INTERVAL.1),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_beacon_is_new_but_keeps_the_fixed_part() {
        let (a, b) = (service_data(), service_data());
        assert_eq!(a.len(), 24);
        assert_eq!(a[..14], b[..14]);
        assert_ne!(a[14..23], b[14..23]);
        assert_eq!(a[23], 0);
    }
}
