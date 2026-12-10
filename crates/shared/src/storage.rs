use crate::models::Profile;
use directories::ProjectDirs;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ProfileStore {
    root_dir: PathBuf,
    profiles_file: PathBuf,
}

impl ProfileStore {
    pub fn new_default() -> io::Result<Self> {
        let dirs = ProjectDirs::from("local", "chrome-tun-router", "chrome-tun-router")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no project dirs"))?;
        Self::with_root_dir(dirs.data_local_dir().to_path_buf())
    }

    pub fn with_root_dir(root_dir: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&root_dir)?;
        let profiles_file = root_dir.join("profiles.json");
        Ok(Self {
            root_dir,
            profiles_file,
        })
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn default_profile_data_dir(&self, id: Uuid) -> PathBuf {
        self.root_dir.join("profiles").join(id.to_string())
    }

    pub fn load(&self) -> io::Result<Vec<Profile>> {
        if !self.profiles_file.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&self.profiles_file)?;
        if raw.trim().is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_str(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Saves profiles atomically using a temporary file and rename.
    pub fn save(&self, profiles: &[Profile]) -> io::Result<()> {
        if let Some(parent) = self.profiles_file.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_path = self
            .profiles_file
            .with_extension(format!("json.tmp.{}", Uuid::new_v4()));
        let payload = serde_json::to_string_pretty(profiles)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(&tmp_path, payload)?;
        fs::rename(&tmp_path, &self.profiles_file)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ProxyConfig, ProxyKind};

    #[test]
    fn saves_and_loads_profiles_atomically() {
        let tmp = std::env::temp_dir().join(format!("ctr_store_test_{}", Uuid::new_v4()));
        let store = ProfileStore::with_root_dir(tmp.clone()).unwrap();
        let id = Uuid::new_v4();
        let profiles = vec![Profile {
            id,
            name: "Profile A".to_string(),
            notes: "Test".to_string(),
            user_data_dir: store.default_profile_data_dir(id),
            proxy: ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".to_string(),
                port: 1080,
                username: None,
                password: None,
                udp_enabled: true,
                block_ipv6_dns: true,
                ipv6_mode: crate::models::Ipv6Mode::Block,
            },
            chrome_binary_override: None,
            created_at: 123456,
        }];
        store.save(&profiles).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(profiles, loaded);
        let _ = fs::remove_dir_all(tmp);
    }
}
