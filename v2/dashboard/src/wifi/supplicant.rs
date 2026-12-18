use std::collections::BTreeMap;

use wifi_ctrl::sta::{KeyMgmt, ScanResult};

use super::{Link, Network, Profile, Result, WifiContext, WifiEvent};

impl WifiContext {
    pub(super) async fn initialize(&mut self) -> Result<()> {
        self.command("SET country PL".into()).await?;
        // A dashboard restart can leave the station associated. Keep that
        // network and replace other in-memory entries from the SD card.
        let status = self.client.get_status().await?;
        let active = status.ssid.filter(|s| {
            status.wpa_state.as_deref() == Some("COMPLETED") && self.profiles.get(s).is_some()
        });
        let listing = self.client.send_custom("LIST_NETWORKS".into()).await?;
        for line in listing.lines().skip(1) {
            let id: usize = line.split('\t').next().unwrap().parse()?;
            if let Some(ssid) = &active
                && Some(id) == status.id
            {
                self.ids.insert(ssid.clone(), id);
            } else {
                self.client.remove_network(id).await?;
            }
        }
        for profile in &self.profiles.networks {
            if !self.ids.contains_key(&profile.ssid) {
                let id = self.install(profile).await?;
                self.ids.insert(profile.ssid.clone(), id);
            }
        }
        Ok(())
    }

    async fn command(&self, command: String) -> Result<()> {
        if self.client.send_custom(command).await? != "OK" {
            return Err("supplicant rejected command".into());
        }
        Ok(())
    }

    async fn install(&self, profile: &Profile) -> Result<usize> {
        let id = self.client.add_network().await?;
        let result: wifi_ctrl::Result = async {
            self.client
                .set_network_ssid(id, profile.ssid.clone())
                .await?;
            if let Some(password) = &profile.password {
                self.client.set_network_keymgmt(id, KeyMgmt::WpaPsk).await?;
                self.client.set_network_psk(id, password.parse()?).await
            } else {
                self.client.set_network_keymgmt(id, KeyMgmt::None).await
            }
        }
        .await;
        if let Err(error) = result {
            let _ = self.client.remove_network(id).await;
            return Err(error.into());
        }
        Ok(id)
    }

    pub(super) async fn select(&mut self, profile: &Profile) -> Result<()> {
        let id = match self.ids.get(&profile.ssid) {
            Some(&id) => id,
            None => self.install(profile).await?,
        };
        // Request only the immediate acknowledgement. HSMC handles the
        // association events and timeout while continuing to process scans.
        if let Err(error) = self.command(format!("SELECT_NETWORK {id}")).await {
            if !self.ids.contains_key(&profile.ssid) {
                let _ = self.client.remove_network(id).await;
            }
            return Err(error);
        }
        self.ids.insert(profile.ssid.clone(), id);
        Ok(())
    }

    // SELECT_NETWORK disables other profiles. Restore them after every attempt.
    // Turning off auto-connect for the active network takes effect on link loss.
    pub(super) async fn restore_auto_connect(&self) -> Result<()> {
        for p in &self.profiles.networks {
            if matches!(&self.snapshot.link, Link::Connected(name) if name == &p.ssid) {
                continue;
            }
            let id = self.ids.get(&p.ssid).ok_or("missing supplicant profile")?;
            let cmd = if !p.auto_connect {
                format!("DISABLE_NETWORK {id}")
            } else if matches!(self.snapshot.link, Link::Connected(_)) {
                format!("ENABLE_NETWORK {id} no-connect")
            } else {
                format!("ENABLE_NETWORK {id}")
            };
            self.command(cmd).await?;
        }
        Ok(())
    }

    pub(super) async fn poll_status(&mut self) -> Result<Option<WifiEvent>> {
        let status = self.client.get_status().await?;
        let connected = status.ssid.filter(|ssid| {
            status.wpa_state.as_deref() == Some("COMPLETED")
                && self.ids.get(ssid).copied() == status.id
                && status.id.is_some()
        });
        if let Some(target) = &self.pending
            && connected.as_ref() != Some(&target.ssid)
        {
            return Ok(None);
        }
        let Some(ssid) = connected else {
            return Ok((self.snapshot.link != Link::Disconnected).then_some(WifiEvent::Lost));
        };
        let next = Link::Connected(ssid);
        let changed = self.snapshot.link != next;
        self.snapshot.link = next;
        self.snapshot.ip_address = status.ip_address;
        self.snapshot.signal_dbm = self
            .client
            .send_custom("SIGNAL_POLL".into())
            .await?
            .lines()
            .find_map(|s| s.strip_prefix("RSSI=")?.parse().ok());
        Ok(changed.then_some(WifiEvent::Linked))
    }

    pub(super) fn ensure_dhcp(&mut self) {
        if let Some(dhcp) = &mut self.dhcp {
            if let Err(error) = dhcp.ensure_running() {
                warn!(%error, "Cannot start udhcpc");
                self.snapshot.error = Some("DHCP failed");
            } else if self.snapshot.error == Some("DHCP failed") {
                self.snapshot.error = None;
            }
        }
    }

    pub(super) fn networks(&self) -> Vec<Network> {
        let mut rows = BTreeMap::new();
        // Keep saved networks manageable even while they are out of range.
        for p in &self.profiles.networks {
            rows.insert(
                &p.ssid,
                Network {
                    ssid: p.ssid.clone(),
                    saved: true,
                    auto_connect: p.auto_connect,
                    open: p.password.is_none(),
                    signal_dbm: None,
                },
            );
        }
        for ap in self.nearby.iter() {
            if ap.name.is_empty() || ap.name.chars().any(char::is_control) {
                continue;
            }
            let open = is_open(ap);
            let row = rows.entry(&ap.name).or_insert_with(|| Network {
                ssid: ap.name.clone(),
                saved: false,
                auto_connect: false,
                open,
                signal_dbm: None,
            });
            if row.signal_dbm.is_none_or(|old| ap.signal > old) {
                row.signal_dbm = Some(ap.signal);
                if !row.saved {
                    row.open = open;
                }
            }
        }
        if let Link::Connected(ssid) = &self.snapshot.link
            && let Some(row) = rows.get_mut(ssid)
        {
            row.signal_dbm = self.snapshot.signal_dbm.or(row.signal_dbm);
        }
        let mut rows: Vec<_> = rows.into_values().collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.signal_dbm));
        rows
    }
}

fn is_open(ap: &ScanResult) -> bool {
    !["WPA", "RSN", "WEP", "OWE", "SAE"]
        .iter()
        .any(|flag| ap.flags.contains(flag))
}
