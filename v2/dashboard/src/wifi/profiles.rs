use std::fs::{self, File};
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use wifi_ctrl::sta::Psk;

pub const PATH: &str = "/mnt/sdcard/wifi.json";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profiles {
    pub networks: Vec<Profile>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub ssid: String,
    // None means an explicitly open network.
    pub password: Option<String>,
    #[serde(default = "enabled")]
    pub auto_connect: bool,
}

fn enabled() -> bool {
    true
}

impl Profile {
    pub fn valid(&self) -> bool {
        (1..=32).contains(&self.ssid.len())
            && !self.ssid.chars().any(char::is_control)
            && self
                .password
                .as_ref()
                .is_none_or(|key| key.parse::<Psk>().is_ok())
    }
}

impl Profiles {
    pub fn get(&self, ssid: &str) -> Option<&Profile> {
        self.networks.iter().find(|p| p.ssid == ssid)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let profiles: Self = serde_json::from_slice(&bytes).map_err(|e| {
            io::Error::other(format!("invalid wifi.json at {}:{}", e.line(), e.column()))
        })?;
        for (i, profile) in profiles.networks.iter().enumerate() {
            if !profile.valid()
                || profiles.networks[..i]
                    .iter()
                    .any(|p| p.ssid == profile.ssid)
            {
                return Err(io::Error::other(format!(
                    "invalid or duplicate Wi-Fi profile {i}"
                )));
            }
        }
        Ok(profiles)
    }

    // Write next to the destination so renaming it is atomic, even on the SD card.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let dir = path.parent().unwrap();
        let mut file = NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        File::open(dir)?.sync_all()
    }
}
