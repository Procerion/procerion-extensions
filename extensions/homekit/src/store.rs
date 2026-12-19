//! What the bridge keeps in its data folder between starts and deploys (`homekit.json`, only the
//! owner may read it): its device id and long-term key, the controllers paired with it, the
//! number of each accessory (the Home app knows an accessory by it) and the configuration
//! number the Home app compares to see that the accessories changed.
use crate::crypto::Signer;
use crate::{hex, unhex};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE: &str = "homekit.json";
/// The most controllers paired with one accessory.
pub const MAX_PAIRINGS: usize = 16;

/// A controller paired with the bridge (an iPhone, a home hub).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pairing {
    pub id: String,
    /// Its Ed25519 public key, hex.
    pub public: String,
    pub admin: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Saved {
    device_id: String,
    /// The Ed25519 seed, hex.
    seed: String,
    #[serde(default)]
    pairings: Vec<Pairing>,
    #[serde(default)]
    aids: BTreeMap<String, u64>,
    #[serde(default)]
    config_hash: String,
    #[serde(default)]
    config_number: u32,
    #[serde(default)]
    forget: u32,
}

pub struct Store {
    path: Option<PathBuf>,
    saved: Saved,
}

impl Store {
    /// The store in `dir`, made when it is not there.
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join(FILE);
        let saved = match std::fs::read_to_string(&path) {
            Ok(text) => {
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Saved::default(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let mut store = Self {
            path: Some(path),
            saved,
        };
        if store.fill() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            store.save()?;
        }
        Ok(store)
    }

    /// A store that is never written (tests).
    pub fn in_memory() -> Self {
        let mut store = Self {
            path: None,
            saved: Saved::default(),
        };
        store.fill();
        store
    }

    /// Gives a new store its id and key; whether it did.
    fn fill(&mut self) -> bool {
        let seed_ok = unhex(&self.saved.seed).is_some_and(|s| s.len() == 32);
        if seed_ok && !self.saved.device_id.is_empty() {
            return false;
        }
        let id = crate::crypto::random::<6>();
        self.saved.device_id = id
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        self.saved.seed = hex(&crate::crypto::random::<32>());
        self.saved.pairings.clear();
        true
    }

    pub fn save(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let text = serde_json::to_string_pretty(&self.saved).map_err(|e| e.to_string())?;
        let temporary = path.with_extension("json.tmp");
        write_private(&temporary, text.as_bytes())
            .and_then(|()| std::fs::rename(&temporary, path))
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// `AA:BB:CC:DD:EE:FF`: the accessory's pairing id.
    pub fn device_id(&self) -> &str {
        &self.saved.device_id
    }

    pub fn signer(&self) -> Signer {
        let seed = unhex(&self.saved.seed).unwrap_or_default();
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(&seed);
        Signer::new(&bytes)
    }

    pub fn paired(&self) -> bool {
        !self.saved.pairings.is_empty()
    }

    pub fn pairings(&self) -> &[Pairing] {
        &self.saved.pairings
    }

    pub fn pairing(&self, id: &str) -> Option<&Pairing> {
        self.saved.pairings.iter().find(|p| p.id == id)
    }

    /// Adds a controller, or changes its permission; an error when it is there with another key
    /// or there is no room.
    pub fn add_pairing(&mut self, pairing: Pairing) -> Result<(), &'static str> {
        if let Some(known) = self.saved.pairings.iter_mut().find(|p| p.id == pairing.id) {
            if known.public != pairing.public {
                return Err("another key");
            }
            known.admin = pairing.admin;
            return Ok(());
        }
        if self.saved.pairings.len() >= MAX_PAIRINGS {
            return Err("no room");
        }
        self.saved.pairings.push(pairing);
        Ok(())
    }

    /// Removes a controller; with no administrator left, every pairing goes. Gives the ids
    /// removed.
    pub fn remove_pairing(&mut self, id: &str) -> Vec<String> {
        let mut removed: Vec<String> = Vec::new();
        self.saved.pairings.retain(|p| {
            let gone = p.id == id;
            if gone {
                removed.push(p.id.clone());
            }
            !gone
        });
        if !self.saved.pairings.iter().any(|p| p.admin) {
            removed.extend(self.saved.pairings.drain(..).map(|p| p.id));
        }
        removed
    }

    /// Forgets every pairing when `forget` is higher than the last seen; whether it did.
    pub fn forget(&mut self, forget: u32) -> bool {
        if forget <= self.saved.forget {
            return false;
        }
        self.saved.forget = forget;
        self.saved.pairings.clear();
        true
    }

    /// The accessory numbers of `ids` (the bridge is 1): kept for the ids seen before, new ones
    /// after the highest.
    pub fn aids(&mut self, ids: &[&str]) -> Vec<u64> {
        ids.iter()
            .map(|id| {
                if let Some(aid) = self.saved.aids.get(*id) {
                    return *aid;
                }
                let next = self.saved.aids.values().copied().max().unwrap_or(1) + 1;
                self.saved.aids.insert((*id).to_owned(), next);
                next
            })
            .collect()
    }

    /// The configuration number for the accessories' `hash`: one higher when it changed
    /// (1–65535, around again after).
    pub fn config_number(&mut self, hash: &str) -> u32 {
        if self.saved.config_hash != hash || self.saved.config_number == 0 {
            self.saved.config_hash = hash.to_owned();
            self.saved.config_number = if self.saved.config_number >= 65535 {
                1
            } else {
                self.saved.config_number + 1
            };
        }
        self.saved.config_number
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_keeps_its_id_pairings_and_numbers_between_starts() {
        let dir =
            std::env::temp_dir().join(format!("procerion-homekit-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = Store::open(&dir).unwrap();
        let id = store.device_id().to_owned();
        assert_eq!(id.len(), 17);
        let key = store.signer().public();
        let admin = Pairing {
            id: "phone".into(),
            public: "aa".into(),
            admin: true,
        };
        store.add_pairing(admin.clone()).unwrap();
        assert_eq!(
            store.add_pairing(Pairing {
                public: "bb".into(),
                ..admin.clone()
            }),
            Err("another key")
        );
        store
            .add_pairing(Pairing {
                id: "hub".into(),
                public: "cc".into(),
                admin: false,
            })
            .unwrap();
        assert_eq!(store.aids(&["a", "b"]), [2, 3]);
        assert_eq!(store.config_number("one"), 1);
        assert_eq!(store.config_number("one"), 1);
        store.save().unwrap();
        let mut again = Store::open(&dir).unwrap();
        assert_eq!(again.device_id(), id);
        assert_eq!(again.signer().public(), key);
        assert!(again.paired());
        assert_eq!(again.aids(&["b", "c", "a"]), [3, 4, 2]);
        assert_eq!(again.config_number("two"), 2);
        // Without an administrator, every pairing goes.
        assert_eq!(again.remove_pairing("phone"), ["phone", "hub"]);
        assert!(!again.paired());
        again.add_pairing(admin).unwrap();
        assert!(!again.forget(0));
        assert!(again.forget(1));
        assert!(!again.paired());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
